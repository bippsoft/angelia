//! Drives daemon enrollment under ADR 0045 and routing under ADR 0051
//! through the server in process, over plain HTTP with an HTTP/1.1 client
//! written out here and tokio-tungstenite.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use angelia_coordinator::auth::{Accounts, StartBootstrap};
use angelia_coordinator::daemons::{Enrollment, JOIN_TOKEN_LIFETIME};
use angelia_coordinator::server::client_address::TrustedProxies;
use angelia_coordinator::server::connections::NotConnected;
use angelia_coordinator::server::daemon::{
    CLOSE_DAEMON_REPLACED, CLOSE_DAEMON_REVOKED, DAEMON_TOKEN_PATH, DAEMON_WEBSOCKET_PATH,
    DAEMONS_PATH, ENROLL_PATH, JOIN_TOKENS_PATH,
};
use angelia_coordinator::server::signing::SIGNING_REQUESTS;
use angelia_coordinator::server::{self, Server};
use angelia_coordinator::storage::{
    AuditAction, AuditActor, AuditLanding, AuditSubject, DaemonId, SqliteStorage, Storage,
};
use angelia_protocol::error_code;
use futures_util::{SinkExt as _, StreamExt as _};
use secrecy::{ExposeSecret as _, SecretString};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

const PASSWORD: &str = "correct horse battery staple";

/// A directory under the system temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "angelia-coordinator-daemon-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running {
    address: SocketAddr,
    server: Arc<Server>,
    storage: Arc<dyn Storage>,
    session: String,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
    _dir: Arc<TempDir>,
}

struct Answer {
    status: u16,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// A server with an owner, and a session of that owner.
async fn start() -> Running {
    let dir = TempDir::new();
    let storage: Arc<dyn Storage> = Arc::new(
        SqliteStorage::open(&dir.0.join("coordinator.db"))
            .await
            .unwrap(),
    );
    let accounts = || {
        Accounts::with_password_params(
            Arc::clone(&storage),
            argon2::Params::new(8, 1, 1, Some(32)).unwrap(),
        )
    };
    let now = SystemTime::now();
    let StartBootstrap::Generated { token, .. } =
        accounts().start_bootstrap(None, now).await.unwrap()
    else {
        panic!("a fresh database has no owner");
    };
    let password = SecretString::from(PASSWORD);
    accounts()
        .bootstrap_owner(&token, "owner", None, &password, now)
        .await
        .unwrap();
    let session = accounts()
        .login("owner", &password, Ipv4Addr::LOCALHOST.into(), now)
        .await
        .unwrap();

    Running::serve(
        storage,
        session.token.expose_secret().to_owned(),
        Arc::new(dir),
    )
    .await
}

impl Running {
    /// Serves `storage` on a new port, as one more coordinator replica would.
    async fn serve(storage: Arc<dyn Storage>, session: String, dir: Arc<TempDir>) -> Running {
        let accounts = Accounts::with_password_params(
            Arc::clone(&storage),
            argon2::Params::new(8, 1, 1, Some(32)).unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = Server::new(
            Arc::clone(&storage),
            accounts,
            None,
            TrustedProxies::default(),
        );
        let task = tokio::spawn(Arc::clone(&server).serve(listener, async {
            let _ = stopped.await;
        }));
        Running {
            address,
            server,
            storage,
            session,
            stop: Some(stop),
            task,
            _dir: dir,
        }
    }

    /// A second replica over the same database.
    async fn replica(&self) -> Running {
        Running::serve(
            Arc::clone(&self.storage),
            self.session.clone(),
            Arc::clone(&self._dir),
        )
        .await
    }

    /// Waits until the registry of this replica says `daemon` is connected or not.
    async fn wait_connected(&self, daemon: DaemonId, connected: bool) {
        let connections = self.server.daemon_connections();
        tokio::time::timeout(Duration::from_secs(10), async {
            while connections.is_connected(daemon) != connected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the daemon never became connected = {connected}"));
    }

    /// Waits until this replica holds `count` client connections.
    async fn wait_clients(&self, count: usize) {
        let clients = self.server.client_connections();
        tokio::time::timeout(Duration::from_secs(10), async {
            while clients.len() != count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the replica never held {count} clients"));
    }

    /// Opens a client connection with the owner's session.
    async fn client(&self) -> WebSocketStream<TcpStream> {
        let count = self.server.client_connections().len();
        let socket = self
            .connect(server::WEBSOCKET_PATH, &self.session)
            .await
            .unwrap();
        self.wait_clients(count + 1).await;
        socket
    }

    /// Opens a client connection as a browser page would, with the session
    /// cookie and the coordinator's own origin.
    async fn browser(&self) -> WebSocketStream<TcpStream> {
        let count = self.server.client_connections().len();
        let port = self.address.port();
        let mut request = format!("ws://localhost:{port}{}", server::WEBSOCKET_PATH)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        let cookie = format!("{}={}", server::SESSION_COOKIE, self.session);
        headers.insert("cookie", cookie.parse().unwrap());
        let origin = format!("http://localhost:{port}");
        headers.insert("origin", origin.parse().unwrap());
        let stream = TcpStream::connect(self.address).await.unwrap();
        let (socket, _) = client_async(request, stream).await.unwrap();
        self.wait_clients(count + 1).await;
        socket
    }

    /// Connects the daemon `id` with `token` and waits until it is registered.
    async fn daemon(&self, id: DaemonId, token: &str) -> WebSocketStream<TcpStream> {
        let socket = self.connect(DAEMON_WEBSOCKET_PATH, token).await.unwrap();
        self.wait_connected(id, true).await;
        socket
    }

    async fn http(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Answer {
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nhost: localhost:{}\r\nconnection: close\r\n",
            self.address.port()
        );
        if let Some(token) = bearer {
            request.push_str(&format!("authorization: Bearer {token}\r\n"));
        }
        match body {
            Some(body) => {
                let body = body.to_string();
                request.push_str(&format!(
                    "content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                ));
            }
            None => request.push_str("content-length: 0\r\n\r\n"),
        }
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let raw = String::from_utf8(raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        Answer {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            body: body.to_owned(),
        }
    }

    /// Mints a join token as the owner and returns its text.
    async fn mint(&self) -> String {
        let answer = self
            .http("POST", JOIN_TOKENS_PATH, Some(&self.session), None)
            .await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        answer.json()["token"].as_str().unwrap().to_owned()
    }

    async fn enroll(&self, join: &str) -> Answer {
        self.http(
            "POST",
            ENROLL_PATH,
            None,
            Some(json!({"join_token": join, "name": "devbox"})),
        )
        .await
    }

    /// Enrolls a daemon and returns its id and token.
    async fn enrolled(&self) -> (DaemonId, String) {
        let join = self.mint().await;
        let answer = self.enroll(&join).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let body = answer.json();
        assert_eq!(body["tenant"], "default");
        (
            DaemonId::parse(body["daemon_id"].as_str().unwrap()).unwrap(),
            body["token"].as_str().unwrap().to_owned(),
        )
    }

    async fn connect(
        &self,
        path: &str,
        token: &str,
    ) -> Result<WebSocketStream<TcpStream>, tungstenite::Error> {
        let mut request = format!("ws://localhost:{}{path}", self.address.port())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        let stream = TcpStream::connect(self.address).await.unwrap();
        client_async(request, stream)
            .await
            .map(|(socket, _)| socket)
    }

    async fn stop(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), &mut self.task)
            .await
            .expect("the server stops")
            .unwrap();
    }
}

fn refused_with<T>(result: Result<T, tungstenite::Error>, status: u16) {
    match result {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status().as_u16(), status),
        Err(other) => panic!("expected HTTP {status}, got {other}"),
        Ok(_) => panic!("expected HTTP {status}, got an upgrade"),
    }
}

/// Sends a ping and waits for its pong.
async fn ping(socket: &mut WebSocketStream<TcpStream>) {
    socket
        .send(Message::Ping(b"angelia".to_vec().into()))
        .await
        .unwrap();
    let pong = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("the coordinator answers the ping");
    let Some(Ok(Message::Pong(pong))) = pong else {
        panic!("expected a pong, got {pong:?}");
    };
    assert_eq!(&pong[..], b"angelia");
}

async fn send(socket: &mut WebSocketStream<TcpStream>, message: &Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// The next text message, as JSON.
async fn receive(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let read = async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).unwrap(),
                Some(Ok(_)) => {}
                other => panic!("the connection ended without a message: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("a message arrives")
}

/// A `thread/read` request for `daemon` with the id `id` in the frame and
/// in `routing.request`.
fn thread_read(daemon: &DaemonId, id: i64) -> Value {
    json!({
        "version": 1,
        "routing": {"tenant": "default", "daemon": daemon.to_string(), "thread": "th-1", "kind": "thread/read", "request": id},
        "payload": {"jsonrpc": "2.0", "id": id, "method": "thread/read"},
    })
}

/// An `item/delta` notification carrying `text`, with `routing` merged in.
fn delta(text: &str, routing: Value) -> Value {
    let mut message = json!({
        "version": 1,
        "routing": {"tenant": "default", "thread": "th-1", "kind": "item/delta"},
        "payload": {"jsonrpc": "2.0", "method": "item/delta", "params": {"turn": "tu-1", "item": "it-1", "text": text}},
    });
    for (key, value) in routing.as_object().unwrap() {
        message["routing"][key] = value.clone();
    }
    message
}

/// A request to the coordinator itself with the id `id`.
fn coordinator_request(method: &str, id: i64, params: Value) -> Value {
    json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": method},
        "payload": {"jsonrpc": "2.0", "id": id, "method": method, "params": params},
    })
}

fn error_of(answer: &Value) -> i64 {
    answer["payload"]["error"]["code"].as_i64().unwrap()
}

async fn close_code(socket: &mut WebSocketStream<TcpStream>) -> u16 {
    let read = async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
                Some(Ok(_)) => {}
                other => panic!("the connection ended without a close frame: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("the coordinator closes the connection")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_token_enrolls_one_daemon_that_connects_and_pings() {
    let server = start().await;
    let minted = server
        .http("POST", JOIN_TOKENS_PATH, Some(&server.session), None)
        .await;
    assert_eq!(minted.status, 201, "{}", minted.body);
    let minted = minted.json();
    let join = minted["token"].as_str().unwrap().to_owned();
    assert!(join.starts_with("agj_"), "{join}");

    let enrolled = server.enroll(&join).await;
    assert_eq!(enrolled.status, 200, "{}", enrolled.body);
    let body = enrolled.json();
    let token = body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("agd_"), "{token}");

    // A second use of the join token is refused.
    let again = server.enroll(&join).await;
    assert_eq!(again.status, 403, "{}", again.body);
    assert_eq!(again.json()["error"], "invalid_join_token");

    let listed = server
        .http("GET", DAEMONS_PATH, Some(&server.session), None)
        .await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let daemons = listed.json()["daemons"].clone();
    assert_eq!(daemons.as_array().unwrap().len(), 1, "{daemons}");
    assert_eq!(daemons[0]["id"], body["daemon_id"]);
    assert_eq!(daemons[0]["tenant"], "default");
    assert_eq!(daemons[0]["name"], "devbox");
    assert_eq!(daemons[0]["revoked_at"], Value::Null);
    assert_eq!(daemons[0]["connected"], false);

    let mut socket = server.connect(DAEMON_WEBSOCKET_PATH, &token).await.unwrap();
    ping(&mut socket).await;
    // The connection registers before it answers the first ping.
    let listed = server
        .http("GET", DAEMONS_PATH, Some(&server.session), None)
        .await
        .json();
    assert_eq!(listed["daemons"][0]["connected"], true, "{listed}");
    // A message that is no envelope is answered, and the connection stays open.
    socket.send(Message::text("{}")).await.unwrap();
    assert_eq!(
        error_of(&receive(&mut socket).await),
        error_code::INVALID_REQUEST
    );
    ping(&mut socket).await;

    // Neither token opens the other's path.
    refused_with(
        server.connect(DAEMON_WEBSOCKET_PATH, &server.session).await,
        401,
    );
    refused_with(server.connect(server::WEBSOCKET_PATH, &token).await, 401);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_endpoints_need_a_session_and_daemon_endpoints_a_daemon_token() {
    let server = start().await;
    let (_, token) = server.enrolled().await;
    for (method, path) in [("POST", JOIN_TOKENS_PATH), ("GET", DAEMONS_PATH)] {
        for bearer in [None, Some(token.as_str())] {
            let answer = server.http(method, path, bearer, None).await;
            assert_eq!(answer.status, 401, "{method} {path}: {}", answer.body);
        }
    }
    for bearer in [None, Some(server.session.as_str())] {
        let answer = server.http("POST", DAEMON_TOKEN_PATH, bearer, None).await;
        assert_eq!(answer.status, 401, "{}", answer.body);
    }
    refused_with(
        server.connect(DAEMON_WEBSOCKET_PATH, "agd_unknown").await,
        401,
    );
    let answer = server
        .http(
            "POST",
            ENROLL_PATH,
            None,
            Some(json!({"join_token": "agj_wrong"})),
        )
        .await;
    assert_eq!(answer.status, 403);
    assert_eq!(answer.json()["error"], "invalid_join_token");
    let answer = server.http("GET", ENROLL_PATH, None, None).await;
    assert_eq!(answer.status, 405);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_join_token_is_refused() {
    let server = start().await;
    let owner = server.storage.users().await.unwrap().remove(0);
    let issued = Enrollment::new(Arc::clone(&server.storage))
        .mint_join_token(&owner, SystemTime::now() - JOIN_TOKEN_LIFETIME)
        .await
        .unwrap();
    let answer = server.enroll(issued.token.expose_secret()).await;
    assert_eq!(answer.status, 403, "{}", answer.body);
    assert_eq!(answer.json()["error"], "join_token_expired");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rotated_token_replaces_the_old_one_on_first_use() {
    let server = start().await;
    let (id, old) = server.enrolled().await;

    let rotated = server
        .http("POST", DAEMON_TOKEN_PATH, Some(&old), None)
        .await;
    assert_eq!(rotated.status, 200, "{}", rotated.body);
    let new = rotated.json()["token"].as_str().unwrap().to_owned();
    assert_ne!(new, old);

    // Until the daemon presents the new token, the old one still works.
    server.connect(DAEMON_WEBSOCKET_PATH, &old).await.unwrap();
    let mut socket = server.connect(DAEMON_WEBSOCKET_PATH, &new).await.unwrap();
    ping(&mut socket).await;
    refused_with(server.connect(DAEMON_WEBSOCKET_PATH, &old).await, 401);
    let answer = server
        .http("POST", DAEMON_TOKEN_PATH, Some(&old), None)
        .await;
    assert_eq!(answer.status, 401);

    let actions: Vec<_> = server
        .storage
        .audit_events_for_daemon(id)
        .await
        .unwrap()
        .into_iter()
        .map(|event| event.action)
        .collect();
    assert_eq!(
        actions,
        [AuditAction::DaemonEnrolled, AuditAction::DaemonTokenRotated]
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_closes_the_connection_and_refuses_the_token() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let (_, other) = server.enrolled().await;
    let mut socket = server.connect(DAEMON_WEBSOCKET_PATH, &token).await.unwrap();
    let mut kept = server.connect(DAEMON_WEBSOCKET_PATH, &other).await.unwrap();
    ping(&mut socket).await;

    let path = format!("{DAEMONS_PATH}/{id}/revoke");
    let answer = server.http("POST", &path, None, None).await;
    assert_eq!(answer.status, 401);
    let answer = server
        .http("POST", &path, Some(&server.session), None)
        .await;
    assert_eq!(answer.status, 204, "{}", answer.body);
    assert_eq!(close_code(&mut socket).await, CLOSE_DAEMON_REVOKED);

    refused_with(server.connect(DAEMON_WEBSOCKET_PATH, &token).await, 401);
    let answer = server
        .http("POST", DAEMON_TOKEN_PATH, Some(&token), None)
        .await;
    assert_eq!(answer.status, 401);
    // The other daemon keeps its connection.
    ping(&mut kept).await;

    let again = server
        .http("POST", &path, Some(&server.session), None)
        .await;
    assert_eq!(again.status, 204);
    let unknown = format!("{DAEMONS_PATH}/{}/revoke", DaemonId::generate());
    for path in [unknown.as_str(), "/api/v1/daemons/not-an-id/revoke"] {
        let answer = server.http("POST", path, Some(&server.session), None).await;
        assert_eq!(answer.status, 404, "{path}");
    }

    let listed = server
        .http("GET", DAEMONS_PATH, Some(&server.session), None)
        .await
        .json();
    assert!(listed["daemons"][0]["revoked_at"].is_u64(), "{listed}");
    server.wait_connected(id, false).await;
    let listed = server
        .http("GET", DAEMONS_PATH, Some(&server.session), None)
        .await
        .json();
    let connected: Vec<_> = listed["daemons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|daemon| {
            (
                daemon["id"].as_str().unwrap() == id.to_string(),
                daemon["connected"].clone(),
            )
        })
        .collect();
    assert!(
        connected.contains(&(true, Value::Bool(false)))
            && connected.contains(&(false, Value::Bool(true))),
        "{listed}"
    );
    let actions: Vec<_> = server
        .storage
        .audit_events_for_daemon(id)
        .await
        .unwrap()
        .into_iter()
        .map(|event| event.action)
        .collect();
    assert_eq!(
        actions,
        [AuditAction::DaemonEnrolled, AuditAction::DaemonRevoked]
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_daemon_connections_as_going_away() {
    let server = start().await;
    let (_, token) = server.enrolled().await;
    let mut socket = server.connect(DAEMON_WEBSOCKET_PATH, &token).await.unwrap();
    ping(&mut socket).await;
    let mut server = server;
    server.stop.take().unwrap().send(()).unwrap();
    assert_eq!(close_code(&mut socket).await, 1001);
    drop(socket);
    tokio::time::timeout(Duration::from_secs(10), &mut server.task)
        .await
        .expect("the server stops")
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_registry_holds_the_newest_connection_of_each_daemon() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let connections = server.server.daemon_connections();
    assert_eq!(
        connections.send(id, "early".to_owned()).await,
        Err(NotConnected)
    );

    let mut first = server.connect(DAEMON_WEBSOCKET_PATH, &token).await.unwrap();
    server.wait_connected(id, true).await;
    assert_eq!(connections.connected(), vec![id]);
    connections.send(id, "hello".to_owned()).await.unwrap();
    let read = tokio::time::timeout(Duration::from_secs(10), first.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = read else {
        panic!("expected the queued text, got {read:?}");
    };
    assert_eq!(text.as_str(), "hello");

    // A second connection of the same daemon replaces the first.
    let mut second = server.connect(DAEMON_WEBSOCKET_PATH, &token).await.unwrap();
    assert_eq!(close_code(&mut first).await, CLOSE_DAEMON_REPLACED);
    ping(&mut second).await;
    assert_eq!(connections.connected(), vec![id]);
    connections.send(id, "again".to_owned()).await.unwrap();
    let read = tokio::time::timeout(Duration::from_secs(10), second.next()).await;
    assert!(
        matches!(&read, Ok(Some(Ok(Message::Text(text)))) if text.as_str() == "again"),
        "{read:?}"
    );

    second.close(None).await.unwrap();
    server.wait_connected(id, false).await;
    assert_eq!(
        connections.send(id, "late".to_owned()).await,
        Err(NotConnected)
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_reconnects_to_another_replica_with_its_rotated_token() {
    let first = start().await;
    let (id, old) = first.enrolled().await;
    let mut socket = first.connect(DAEMON_WEBSOCKET_PATH, &old).await.unwrap();
    first.wait_connected(id, true).await;

    // The first replica issues a new token, then goes away.
    let rotated = first
        .http("POST", DAEMON_TOKEN_PATH, Some(&old), None)
        .await;
    assert_eq!(rotated.status, 200, "{}", rotated.body);
    let new = rotated.json()["token"].as_str().unwrap().to_owned();
    let second = first.replica().await;
    let mut first = first;
    first.stop.take().unwrap().send(()).unwrap();
    assert_eq!(close_code(&mut socket).await, 1001);
    drop(socket);
    tokio::time::timeout(Duration::from_secs(10), &mut first.task)
        .await
        .expect("the first replica stops")
        .unwrap();

    // The second replica knows the pending token from the database alone.
    let mut socket = second.connect(DAEMON_WEBSOCKET_PATH, &new).await.unwrap();
    ping(&mut socket).await;
    second.wait_connected(id, true).await;
    assert!(!first.server.daemon_connections().is_connected(id));
    refused_with(second.connect(DAEMON_WEBSOCKET_PATH, &old).await, 401);
    second.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_answers_and_notifications_travel_between_clients_and_daemons() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut one = server.client().await;
    let mut two = server.client().await;

    // The request arrives with the sending client named and its payload untouched.
    let request = thread_read(&id, 7);
    send(&mut one, &request).await;
    let arrived = receive(&mut daemon).await;
    assert_eq!(arrived["payload"], request["payload"]);
    assert_eq!(arrived["routing"]["daemon"], id.to_string());
    assert_eq!(arrived["routing"]["request"], 7);
    let client = arrived["routing"]["client"].as_str().unwrap().to_owned();

    // The answer reaches the client that asked and no other.
    let mut answer = arrived.clone();
    answer["payload"] = json!({"jsonrpc": "2.0", "id": 7, "result": {"id": "th-1"}});
    send(&mut daemon, &answer).await;
    assert_eq!(receive(&mut one).await["payload"], answer["payload"]);

    // A notification without a client reaches every client, naming the daemon.
    send(&mut daemon, &delta("both", json!({}))).await;
    for socket in [&mut one, &mut two] {
        let note = receive(socket).await;
        assert_eq!(note["payload"]["params"]["text"], "both");
        assert_eq!(note["routing"]["daemon"], id.to_string());
    }

    // A request for one client reaches it alone, and its answer returns
    // under the client the coordinator named, whatever the client wrote.
    let approval = json!({
        "version": 1,
        "routing": {"tenant": "default", "thread": "th-1", "kind": "approval/request", "client": client},
        "payload": {"jsonrpc": "2.0", "id": "a1", "method": "approval/request", "params": {}},
    });
    send(&mut daemon, &approval).await;
    send(&mut daemon, &delta("after", json!({}))).await;
    let asked = receive(&mut one).await;
    assert_eq!(asked["payload"], approval["payload"]);
    assert_eq!(
        receive(&mut two).await["payload"]["params"]["text"],
        "after"
    );
    assert_eq!(
        receive(&mut one).await["payload"]["params"]["text"],
        "after"
    );
    let mut reply = asked.clone();
    reply["routing"]["client"] = json!("forged");
    reply["payload"] = json!({"jsonrpc": "2.0", "id": "a1", "result": {"option": "allow", "scope": {"type": "once"}}});
    send(&mut one, &reply).await;
    let answered = receive(&mut daemon).await;
    assert_eq!(answered["routing"]["client"], client);
    assert_eq!(answered["payload"], reply["payload"]);
    drop((daemon, one, two));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn undeliverable_requests_are_answered_and_a_reconnect_resumes_routing() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut client = server.client().await;

    // The daemon is enrolled and not connected.
    send(&mut client, &thread_read(&id, 1)).await;
    let answer = receive(&mut client).await;
    assert_eq!(error_of(&answer), error_code::DAEMON_UNAVAILABLE);
    assert_eq!(answer["payload"]["id"], 1);
    assert_eq!(answer["routing"]["kind"], "thread/read");

    // No daemon, a daemon id no daemon has, and another tenant.
    let mut nameless = thread_read(&id, 2);
    nameless["routing"]
        .as_object_mut()
        .unwrap()
        .remove("daemon");
    let mut unknown = thread_read(&id, 3);
    unknown["routing"]["daemon"] = json!("devbox");
    let mut foreign = thread_read(&id, 4);
    foreign["routing"]["tenant"] = json!("acme");
    for (message, code) in [
        (nameless, error_code::INVALID_REQUEST),
        (unknown, error_code::DAEMON_UNAVAILABLE),
        (foreign, error_code::INVALID_REQUEST),
    ] {
        send(&mut client, &message).await;
        let answer = receive(&mut client).await;
        assert_eq!(error_of(&answer), code, "{message}");
        assert_eq!(answer["payload"]["id"], message["routing"]["request"]);
    }

    // The daemon connects and leaves before it answers.
    let mut daemon = server.daemon(id, &token).await;
    send(&mut client, &thread_read(&id, 5)).await;
    assert_eq!(receive(&mut daemon).await["routing"]["request"], 5);
    daemon.close(None).await.unwrap();
    let answer = receive(&mut client).await;
    assert_eq!(error_of(&answer), error_code::DAEMON_UNAVAILABLE);
    assert_eq!(answer["payload"]["id"], 5);
    assert_eq!(answer["routing"]["daemon"], id.to_string());

    // Once it reconnects, the same client connection reaches it again.
    server.wait_connected(id, false).await;
    let mut daemon = server.daemon(id, &token).await;
    send(&mut client, &thread_read(&id, 6)).await;
    assert_eq!(receive(&mut daemon).await["routing"]["request"], 6);

    // A client on another replica does not reach it.
    let replica = server.replica().await;
    let mut far = replica.client().await;
    send(&mut far, &thread_read(&id, 7)).await;
    assert_eq!(
        error_of(&receive(&mut far).await),
        error_code::DAEMON_UNAVAILABLE
    );
    drop((daemon, client, far));
    replica.stop().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_speaks_only_for_itself_in_its_own_tenant() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let (other, _) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut client = server.client().await;

    for refused in [
        delta("other daemon", json!({"daemon": other.to_string()})),
        // Only the coordinator reports task changes.
        json!({
            "version": 1,
            "routing": {"tenant": "default", "kind": "task/changed"},
            "payload": {"jsonrpc": "2.0", "method": "task/changed", "params": {}},
        }),
        delta("other tenant", json!({"tenant": "acme"})),
        // An answer to a client request that names no client.
        json!({
            "version": 1,
            "routing": {"tenant": "default", "kind": "thread/read", "request": 1},
            "payload": {"jsonrpc": "2.0", "id": 1, "result": {}},
        }),
    ] {
        send(&mut daemon, &refused).await;
    }
    send(
        &mut daemon,
        &delta("own", json!({"daemon": id.to_string()})),
    )
    .await;
    let note = receive(&mut client).await;
    assert_eq!(note["payload"]["params"]["text"], "own");

    // An envelope of another version is answered, not dropped.
    send(&mut daemon, &json!({"version": 2})).await;
    assert_eq!(
        error_of(&receive(&mut daemon).await),
        error_code::UNSUPPORTED_VERSION
    );
    drop((daemon, client));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_are_created_listed_and_moved_and_changes_reach_subscribers() {
    let server = start().await;
    let (daemon, _) = server.enrolled().await;
    let mut watcher = server.client().await;
    let mut other = server.client().await;

    send(
        &mut watcher,
        &coordinator_request("task/list", 1, json!({"subscribe": true})),
    )
    .await;
    let listed = receive(&mut watcher).await;
    assert_eq!(listed["payload"]["result"], json!({"tasks": []}));

    // A client that did not subscribe creates a task and gets it back.
    let create = json!({"daemon": daemon.to_string(), "repository": "angelia", "agent": "claude"});
    send(&mut other, &coordinator_request("task/create", 2, create)).await;
    let created = receive(&mut other).await;
    assert_eq!(created["routing"]["kind"], "task/create");
    let task = created["payload"]["result"].clone();
    assert_eq!(task["state"], "created");
    assert_eq!(task["revision"], 1);
    assert_eq!(task["daemon"], daemon.to_string());
    assert!(task.get("workspace").is_none(), "{task}");

    // The subscriber is told, with the same task.
    let note = receive(&mut watcher).await;
    assert_eq!(
        note["routing"],
        json!({"tenant": "default", "kind": "task/changed"})
    );
    assert_eq!(note["payload"]["method"], "task/changed");
    assert_eq!(note["payload"]["params"]["task"], task);

    let id = task["id"].as_str().unwrap();
    let update = json!({"task": id, "state": "preparing", "workspace": "/srv/ws/1"});
    send(&mut other, &coordinator_request("task/update", 3, update)).await;
    let moved = receive(&mut other).await["payload"]["result"].clone();
    assert_eq!(moved["state"], "preparing");
    assert_eq!(moved["workspace"], "/srv/ws/1");
    assert_eq!(moved["revision"], 2);
    assert_eq!(
        receive(&mut watcher).await["payload"]["params"]["task"],
        moved
    );

    // A move the table refuses, and every move the table leaves to the
    // task's daemon, changes nothing and names both states.
    for state in [
        "landed", "running", "waiting", "review", "landing", "failed",
    ] {
        let refused = json!({"task": id, "state": state});
        send(&mut other, &coordinator_request("task/update", 4, refused)).await;
        let answer = receive(&mut other).await;
        assert_eq!(
            error_of(&answer),
            error_code::TASK_TRANSITION_REFUSED,
            "{answer}"
        );
        assert_eq!(
            answer["payload"]["error"]["data"],
            json!({"from": "preparing", "to": state})
        );
    }

    for (params, code) in [
        (
            json!({"task": uuid::Uuid::now_v7().to_string(), "state": "failed"}),
            error_code::TASK_NOT_FOUND,
        ),
        (
            json!({"task": "not-a-task", "state": "failed"}),
            error_code::TASK_NOT_FOUND,
        ),
        (json!({"task": id}), error_code::INVALID_PARAMS),
        (
            json!({"task": id, "state": "paused"}),
            error_code::INVALID_PARAMS,
        ),
    ] {
        send(
            &mut other,
            &coordinator_request("task/update", 5, params.clone()),
        )
        .await;
        assert_eq!(error_of(&receive(&mut other).await), code, "{params}");
    }
    for params in [
        json!({"daemon": uuid::Uuid::now_v7().to_string(), "repository": "angelia", "agent": "claude"}),
        json!({"daemon": daemon.to_string(), "repository": "", "agent": "claude"}),
    ] {
        send(
            &mut other,
            &coordinator_request("task/create", 6, params.clone()),
        )
        .await;
        assert_eq!(
            error_of(&receive(&mut other).await),
            error_code::INVALID_PARAMS,
            "{params}"
        );
    }

    // The list holds the stored task, and nothing refused reached the subscriber.
    send(
        &mut watcher,
        &coordinator_request("task/list", 7, json!({})),
    )
    .await;
    let listed = receive(&mut watcher).await;
    assert_eq!(listed["payload"]["id"], 7);
    assert_eq!(listed["payload"]["result"]["tasks"], json!([moved]));
    drop((watcher, other));
    server.stop().await;
}

/// A `task/report` from a daemon for `task` in `state`.
fn report(task: &str, state: &str) -> Value {
    json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": "task/report"},
        "payload": {"jsonrpc": "2.0", "method": "task/report", "params": {"task": task, "state": state}},
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_reports_its_own_tasks_and_learns_of_their_archive() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let (other_id, other_token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut other = server.daemon(other_id, &other_token).await;
    let mut client = server.client().await;

    send(
        &mut client,
        &coordinator_request("task/list", 1, json!({"subscribe": true})),
    )
    .await;
    receive(&mut client).await;
    let create = json!({"daemon": id.to_string(), "repository": "angelia", "agent": "claude"});
    send(&mut client, &coordinator_request("task/create", 2, create)).await;
    let task = receive(&mut client).await["payload"]["result"].clone();
    receive(&mut client).await;
    let task_id = task["id"].as_str().unwrap().to_owned();
    let update = json!({"task": task_id, "state": "preparing"});
    send(&mut client, &coordinator_request("task/update", 3, update)).await;
    receive(&mut client).await;
    receive(&mut client).await;

    // Another daemon's report, a report the table refuses and a report of
    // the stored state change nothing, so the first change the subscriber
    // sees is the daemon's own report.
    send(&mut other, &report(&task_id, "running")).await;
    send(&mut daemon, &report(&task_id, "landed")).await;
    send(&mut daemon, &report(&task_id, "preparing")).await;
    send(&mut daemon, &report(&task_id, "running")).await;
    let note = receive(&mut client).await;
    assert_eq!(note["payload"]["method"], "task/changed");
    let moved = &note["payload"]["params"]["task"];
    assert_eq!(moved["state"], "running", "{note}");
    assert_eq!(moved["revision"], 3, "{note}");

    // Archiving the task tells its daemon.
    let archive = json!({"task": task_id, "state": "archived"});
    send(&mut client, &coordinator_request("task/update", 4, archive)).await;
    assert_eq!(
        receive(&mut client).await["payload"]["result"]["state"],
        "archived"
    );
    let told = receive(&mut daemon).await;
    assert_eq!(
        told["routing"],
        json!({"tenant": "default", "daemon": id.to_string(), "kind": "task/archived"})
    );
    assert_eq!(told["payload"]["params"], json!({"task": task_id}));

    // A later report of the archived task, such as after a reconnect, is
    // answered with the archive again.
    send(&mut daemon, &report(&task_id, "review")).await;
    assert_eq!(
        receive(&mut daemon).await["payload"]["method"],
        "task/archived"
    );
    drop((daemon, other, client));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_report_of_landed_writes_one_landed_audit_event() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut client = server.client().await;

    send(
        &mut client,
        &coordinator_request("task/list", 1, json!({"subscribe": true})),
    )
    .await;
    receive(&mut client).await;
    let create = json!({"daemon": id.to_string(), "repository": "re-1", "agent": "claude"});
    send(&mut client, &coordinator_request("task/create", 2, create)).await;
    let task_id = receive(&mut client).await["payload"]["result"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    receive(&mut client).await;
    for state in ["preparing", "running", "review", "landing"] {
        moved(&mut daemon, &mut client, &task_id, state).await;
    }

    // Only the task's daemon moves it to `landed`, with the landing it made.
    let update = json!({"task": task_id, "state": "landed"});
    send(&mut client, &coordinator_request("task/update", 7, update)).await;
    let answer = receive(&mut client).await;
    assert_eq!(error_of(&answer), error_code::TASK_TRANSITION_REFUSED);
    assert_eq!(
        answer["payload"]["error"]["data"],
        json!({"from": "landing", "to": "landed"})
    );

    // A report of `landed` without its landing is dropped, and the one with
    // it moves the task.
    send(&mut daemon, &report(&task_id, "landed")).await;
    let commit = "5e".repeat(20);
    let signer = "0123456789ABCDEF0123456789ABCDEF01234567";
    let landed = json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": "task/report"},
        "payload": {"jsonrpc": "2.0", "method": "task/report", "params": {
            "task": task_id,
            "state": "landed",
            "landed": {"repository": "re-1", "target": "refs/heads/main", "commit": commit, "signer": signer},
        }},
    });
    send(&mut daemon, &landed).await;
    let note = receive(&mut client).await;
    assert_eq!(
        note["payload"]["params"]["task"]["state"], "landed",
        "{note}"
    );
    assert_eq!(note["payload"]["params"]["task"]["revision"], 6, "{note}");

    let events = server
        .storage
        .audit_events_for_subject(&AuditSubject::Task(task_id.clone()))
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].action, AuditAction::Landed);
    assert_eq!(events[0].actor, AuditActor::Daemon(id));
    assert_eq!(
        events[0].landing,
        Some(AuditLanding {
            repository: "re-1".to_owned(),
            target: "refs/heads/main".to_owned(),
            commit,
            signer: signer.to_owned(),
        })
    );
    drop((daemon, client));
    server.stop().await;
}

/// A `task/report` of `review` from a daemon for `task`, whose landing
/// stopped with `code`.
fn stopped(task: &str, code: &str) -> Value {
    json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": "task/report"},
        "payload": {"jsonrpc": "2.0", "method": "task/report", "params": {
            "task": task,
            "state": "review",
            "stopped": {"code": code, "message": format!("the landing stopped with {code}")},
        }},
    })
}

/// Moves `task` to `state` with a report of its daemon and returns the task
/// of the `task/changed` that reaches the subscribed `client`.
async fn moved(
    daemon: &mut WebSocketStream<TcpStream>,
    client: &mut WebSocketStream<TcpStream>,
    task: &str,
    state: &str,
) -> Value {
    send(daemon, &report(task, state)).await;
    receive(client).await["payload"]["params"]["task"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_landing_reaches_subscribers_until_the_next_landing() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut client = server.client().await;
    send(
        &mut client,
        &coordinator_request("task/list", 1, json!({"subscribe": true})),
    )
    .await;
    receive(&mut client).await;
    let create = json!({"daemon": id.to_string(), "repository": "angelia", "agent": "claude"});
    send(&mut client, &coordinator_request("task/create", 2, create)).await;
    let task_id = receive(&mut client).await["payload"]["result"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    receive(&mut client).await;
    for state in ["preparing", "running", "review", "landing"] {
        moved(&mut daemon, &mut client, &task_id, state).await;
    }

    // The stop ends the landing, and every subscriber reads its reason.
    send(&mut daemon, &stopped(&task_id, "target_moved")).await;
    let task = receive(&mut client).await["payload"]["params"]["task"].clone();
    assert_eq!(task["state"], "review", "{task}");
    assert_eq!(task["revision"], 6, "{task}");
    assert_eq!(
        task["landing_stopped"],
        json!({"code": "target_moved", "message": "the landing stopped with target_moved"})
    );

    // A rejected signature leaves the task in `review` with a new reason.
    send(&mut daemon, &stopped(&task_id, "signature_rejected")).await;
    let task = receive(&mut client).await["payload"]["params"]["task"].clone();
    assert_eq!(task["revision"], 7, "{task}");
    assert_eq!(task["landing_stopped"]["code"], "signature_rejected");

    // A stop for a running task is dropped, and the reason stays until the
    // next landing starts. The daemon's reports are taken in order, so its
    // report of `review` comes after the dropped stop.
    let task = moved(&mut daemon, &mut client, &task_id, "running").await;
    assert_eq!(task["landing_stopped"]["code"], "signature_rejected");
    send(&mut daemon, &stopped(&task_id, "push_refused")).await;
    send(&mut daemon, &report(&task_id, "review")).await;
    let task = receive(&mut client).await["payload"]["params"]["task"].clone();
    assert_eq!(task["state"], "review", "{task}");
    assert_eq!(task["revision"], 9, "{task}");
    assert_eq!(task["landing_stopped"]["code"], "signature_rejected");
    let task = moved(&mut daemon, &mut client, &task_id, "landing").await;
    assert!(task.get("landing_stopped").is_none(), "{task}");
    drop((daemon, client));
    server.stop().await;
}

/// An `approval/declined` from a daemon for the approval `item` of `task`,
/// which Plan only declined.
fn approval_declined(task: &str, item: &str) -> Value {
    json!({
        "version": 1,
        "routing": {"tenant": "default", "thread": task, "kind": "approval/declined"},
        "payload": {"jsonrpc": "2.0", "method": "approval/declined", "params": {"task": task, "item": item, "reason": "plan_only"}},
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_the_daemon_declined_is_audited_for_its_own_task_only() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let (other_id, other_token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut other = server.daemon(other_id, &other_token).await;
    let mut client = server.client().await;
    let create = json!({"daemon": id.to_string(), "repository": "angelia", "agent": "codex"});
    send(&mut client, &coordinator_request("task/create", 1, create)).await;
    let task = receive(&mut client).await["payload"]["result"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Another daemon's notice about the task is dropped, and the task's own
    // daemon's notice is audited as a rejection with the daemon as the actor.
    send(&mut other, &approval_declined(&task, "it-3")).await;
    send(&mut daemon, &approval_declined(&task, "it-4")).await;
    let subject = |item: &str| AuditSubject::Approval {
        thread: task.as_str().into(),
        item: item.into(),
    };
    let read = async {
        loop {
            let events = server
                .storage
                .audit_events_for_subject(&subject("it-4"))
                .await
                .unwrap();
            if let Some(event) = events.into_iter().next() {
                return event;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let event = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("the declined approval is audited in time");
    assert_eq!(event.action, AuditAction::ApprovalRejected);
    assert_eq!(event.actor, AuditActor::Daemon(id));
    assert_eq!(event.daemon, Some(id));
    let refused = server
        .storage
        .audit_events_for_subject(&subject("it-3"))
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    drop((daemon, other, client));
    server.stop().await;
}

/// A `signing/request` whose nonce is the hexadecimal `index`.
fn signing_request(index: u32) -> Value {
    let nonce = format!("{index:032x}");
    json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": "signing/request", "request": nonce},
        "payload": {"jsonrpc": "2.0", "id": nonce, "method": "signing/request", "params": {"payload": "tree 1\n"}},
    })
}

/// The actions and actor kinds the audit log holds for the signing request
/// `nonce`, once it holds `count` of them, sorted.
async fn audited(
    storage: &dyn Storage,
    nonce: &str,
    count: usize,
) -> Vec<(AuditAction, &'static str)> {
    let subject = AuditSubject::SigningRequest(nonce.to_owned());
    let read = async {
        loop {
            let events = storage.audit_events_for_subject(&subject).await.unwrap();
            if events.len() >= count {
                let mut events: Vec<_> = events
                    .into_iter()
                    .map(|event| {
                        let actor = match event.actor {
                            AuditActor::User(_) => "user",
                            AuditActor::Daemon(_) => "daemon",
                            _ => "other",
                        };
                        (event.action, actor)
                    })
                    .collect();
                events.sort_by_key(|(action, actor)| (action.as_str(), *actor));
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("the audit log never held {count} events for {nonce}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_requests_reach_native_clients_once_and_are_audited() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut native = server.client().await;
    let mut browser = server.browser().await;

    // The request reaches the native client and not the browser, which
    // reads the notification sent after it first.
    let request = signing_request(1);
    let nonce = request["routing"]["request"].as_str().unwrap().to_owned();
    send(&mut daemon, &request).await;
    send(&mut daemon, &delta("after", json!({}))).await;
    let asked = receive(&mut native).await;
    assert_eq!(asked["payload"], request["payload"]);
    assert_eq!(asked["routing"]["daemon"], id.to_string());
    assert_eq!(asked["routing"]["request"], nonce);
    let after = |note: Value| note["payload"]["params"]["text"].clone();
    assert_eq!(after(receive(&mut browser).await), "after");
    assert_eq!(after(receive(&mut native).await), "after");

    // Only the first answer from the native client reaches the daemon.
    let answer = json!({
        "version": 1,
        "routing": {"tenant": "default", "daemon": id.to_string(), "kind": "signing/request", "request": nonce},
        "payload": {"jsonrpc": "2.0", "id": nonce, "result": {"signature": "sig"}},
    });
    send(&mut browser, &answer).await;
    send(&mut native, &answer).await;
    send(&mut native, &answer).await;
    send(&mut native, &thread_read(&id, 9)).await;
    let arrived = receive(&mut daemon).await;
    assert_eq!(arrived["payload"], answer["payload"]);
    assert!(arrived["routing"]["client"].is_string(), "{arrived}");
    assert_eq!(receive(&mut daemon).await["routing"]["kind"], "thread/read");

    // The daemon's report settles the request, and a replayed request is
    // refused without an answer.
    let report = json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": "signing/report"},
        "payload": {"jsonrpc": "2.0", "method": "signing/report", "params": {"nonce": nonce, "outcome": "signed"}},
    });
    send(&mut daemon, &report).await;
    send(&mut daemon, &request).await;
    assert_eq!(
        audited(server.storage.as_ref(), &nonce, 5).await,
        [
            (AuditAction::SigningCompleted, "user"),
            (AuditAction::SigningRejected, "daemon"),
            (AuditAction::SigningRejected, "user"),
            (AuditAction::SigningRejected, "user"),
            (AuditAction::SigningRequested, "daemon"),
        ]
    );

    // A daemon has a few requests relayed in its window and no more. The
    // first message either side reads after the replay is about the next
    // request, so the replay was neither relayed nor answered.
    for index in 2..=u32::try_from(SIGNING_REQUESTS).unwrap() {
        let next = signing_request(index);
        send(&mut daemon, &next).await;
        assert_eq!(receive(&mut native).await["payload"], next["payload"]);
    }
    let limited = signing_request(100);
    send(&mut daemon, &limited).await;
    let refused = receive(&mut daemon).await;
    assert_eq!(refused["routing"]["request"], limited["routing"]["request"]);
    assert_eq!(refused["payload"]["id"], limited["routing"]["request"]);
    assert_eq!(error_of(&refused), error_code::INVALID_REQUEST);
    assert!(
        refused["payload"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too many"),
        "{refused}"
    );
    let limited = limited["routing"]["request"].as_str().unwrap();
    assert_eq!(
        audited(server.storage.as_ref(), limited, 1).await,
        [(AuditAction::SigningRejected, "daemon")]
    );
    drop((daemon, native, browser));
    server.stop().await;
}

/// A message from a daemon about the task `task`, of kind `kind`, with
/// `payload` and `request` as `routing.request` when it is a request.
fn from_daemon(task: &str, kind: &str, request: Option<&str>, payload: Value) -> Value {
    let mut message = json!({
        "version": 1,
        "routing": {"tenant": "default", "thread": task, "kind": kind},
        "payload": payload,
    });
    if let Some(request) = request {
        message["routing"]["request"] = json!(request);
    }
    message
}

/// The events the audit log holds for the approval item `item` of `task`,
/// once it holds `count` of them.
async fn approval_events(
    storage: &dyn Storage,
    task: &str,
    item: &str,
    count: usize,
) -> Vec<(AuditAction, AuditActor)> {
    let subject = AuditSubject::Approval {
        thread: task.into(),
        item: item.into(),
    };
    let read = async {
        loop {
            let events = storage.audit_events_for_subject(&subject).await.unwrap();
            if events.len() >= count {
                return events
                    .into_iter()
                    .map(|event| (event.action, event.actor))
                    .collect();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("the audit log never held {count} events for {item}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_makes_a_rule_that_answers_later_calls_until_it_is_revoked() {
    let server = start().await;
    let (id, token) = server.enrolled().await;
    let mut daemon = server.daemon(id, &token).await;
    let mut client = server.client().await;
    let create = json!({"daemon": id.to_string(), "repository": "angelia", "agent": "claude"});
    send(&mut client, &coordinator_request("task/create", 1, create)).await;
    let task = receive(&mut client).await["payload"]["result"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The client answers an approval for the task, and its daemon reports
    // the answer with the client the coordinator wrote into the routing.
    let target = json!({"type": "file", "tool": "Edit", "path": "src/main.rs"});
    let params = json!({
        "turn": "tu-1",
        "item": "it-2",
        "prompt": {
            "call": "it-1",
            "tool": "Edit",
            "title": "Edit src/main.rs",
            "options": [{"id": "allow", "label": "Allow", "kind": "allow_once"}],
            "scopes": [{"type": "once"}, {"type": "task", "target": target}],
        },
    });
    let request =
        json!({"jsonrpc": "2.0", "id": "da-1", "method": "approval/request", "params": params});
    send(
        &mut daemon,
        &from_daemon(&task, "approval/request", Some("da-1"), request),
    )
    .await;
    let asked = receive(&mut client).await;
    assert_eq!(asked["payload"]["method"], "approval/request", "{asked}");
    let scope = json!({"type": "task", "target": target});
    let answer = json!({
        "version": 1,
        "routing": {"tenant": "default", "daemon": id.to_string(), "thread": task, "kind": "approval/request", "request": "da-1"},
        "payload": {"jsonrpc": "2.0", "id": "da-1", "result": {"option": "allow", "scope": scope}},
    });
    send(&mut client, &answer).await;
    let arrived = receive(&mut daemon).await;
    let answering = arrived["routing"]["client"].clone();
    assert!(answering.is_string(), "{arrived}");

    // A report naming another client is not the answer the coordinator saw.
    let report = |client: &Value| {
        let params = json!({"task": task, "item": "it-2", "request": "da-1", "client": client, "effect": "allow", "scope": scope});
        from_daemon(
            &task,
            "approval/report",
            None,
            json!({"jsonrpc": "2.0", "method": "approval/report", "params": params}),
        )
    };
    send(&mut daemon, &report(&json!("forged"))).await;
    send(&mut daemon, &report(&answering)).await;
    let events = approval_events(server.storage.as_ref(), &task, "it-2", 1).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, AuditAction::ApprovalAllowed);
    assert!(matches!(events[0].1, AuditActor::User(_)), "{events:?}");

    // The rule is listed for the tenant. The coordinator stores it after it
    // audits the answer, so the list is read until the rule appears.
    let listed = async {
        for request in 100.. {
            send(
                &mut client,
                &coordinator_request("rule/list", request, json!({})),
            )
            .await;
            let rules = receive(&mut client).await["payload"]["result"]["rules"].clone();
            if !rules.as_array().unwrap().is_empty() {
                return rules;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        unreachable!()
    };
    let rules = tokio::time::timeout(Duration::from_secs(10), listed)
        .await
        .expect("the rule was never listed");
    assert_eq!(rules.as_array().unwrap().len(), 1, "{rules}");
    let rule = rules[0].clone();
    assert_eq!(rule["scope"], scope);
    assert_eq!(rule["effect"], "allow");
    assert_eq!(rule["task"], task);
    assert_eq!(rule["repository"], "angelia");

    // A later call on the same file is answered by the rule, and audited
    // as its answer, while a call on another file is not.
    let matching = |request: &str, item: &str, path: &str| {
        let params = json!({"task": task, "item": item, "call": {"tool": "Edit", "input": {"file_path": path}, "paths": [path]}});
        from_daemon(
            &task,
            "rule/match",
            Some(request),
            json!({"jsonrpc": "2.0", "id": request, "method": "rule/match", "params": params}),
        )
    };
    send(&mut daemon, &matching("da-2", "it-4", "src/main.rs")).await;
    let matched = receive(&mut daemon).await;
    assert_eq!(matched["routing"]["kind"], "rule/match", "{matched}");
    assert_eq!(matched["routing"]["request"], "da-2");
    assert!(matched["routing"].get("client").is_none(), "{matched}");
    assert_eq!(matched["payload"]["id"], "da-2");
    assert_eq!(matched["payload"]["result"]["rule"], rule);
    let events = approval_events(server.storage.as_ref(), &task, "it-4", 1).await;
    assert_eq!(events[0].0, AuditAction::ApprovalAllowed);
    assert!(matches!(events[0].1, AuditActor::Rule { .. }), "{events:?}");
    send(&mut daemon, &matching("da-3", "it-6", "src/lib.rs")).await;
    assert_eq!(receive(&mut daemon).await["payload"]["result"], json!({}));

    // A revoked rule answers nothing, and revoking it again is refused.
    let revoke = json!({"rule": rule["id"]});
    send(
        &mut client,
        &coordinator_request("rule/revoke", 3, revoke.clone()),
    )
    .await;
    assert_eq!(receive(&mut client).await["payload"]["result"], Value::Null);
    send(&mut client, &coordinator_request("rule/revoke", 4, revoke)).await;
    assert_eq!(
        error_of(&receive(&mut client).await),
        error_code::RULE_UNKNOWN
    );
    send(&mut daemon, &matching("da-4", "it-8", "src/main.rs")).await;
    assert_eq!(receive(&mut daemon).await["payload"]["result"], json!({}));
    drop((daemon, client));
    server.stop().await;
}
