//! Drives the client server of ADR 0043 in process, over plain HTTP and TLS,
//! with an HTTP/1.1 client written out here and tokio-tungstenite.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use angelia_coordinator::auth::{Accounts, SESSION_LIFETIME, StartBootstrap};
use angelia_coordinator::config::Tls;
use angelia_coordinator::passkey::Passkeys;
use angelia_coordinator::passkey::RelyingParty;
use angelia_coordinator::secret::{Resolved, SecretOrigin};
use angelia_coordinator::server::client_address::TrustedProxies;
use angelia_coordinator::server::limits::{ADDRESS_BURST, OPTIONS_BURST};
use angelia_coordinator::server::{self, CLOSE_LOGGED_OUT, CLOSE_SESSION_EXPIRED, Server};
use angelia_coordinator::storage::{AuditAction, SqliteStorage, Storage};
use angelia_protocol::error_code;
use futures_util::{SinkExt as _, StreamExt as _};
use rustls::pki_types::{CertificateDer, ServerName};
use secrecy::{ExposeSecret as _, SecretSlice, SecretString};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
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
            "angelia-coordinator-server-{}-{}",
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

/// Argon2id parameters far below the production ones, so tests stay fast.
fn accounts(storage: &Arc<dyn Storage>) -> Accounts {
    Accounts::with_password_params(
        Arc::clone(storage),
        argon2::Params::new(8, 1, 1, Some(32)).unwrap(),
    )
}

/// A running server on a loopback port.
struct Running {
    address: SocketAddr,
    storage: Arc<dyn Storage>,
    /// The bootstrap token, when the owner was not created up front.
    bootstrap_token: Option<SecretString>,
    /// The certificate clients trust, when the server speaks TLS.
    certificate: Option<CertificateDer<'static>>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
    _dir: TempDir,
}

struct Options {
    tls: bool,
    owner: bool,
}

async fn start(options: Options) -> Running {
    start_behind(options, TrustedProxies::default()).await
}

/// Starts a server that believes the forwarded headers of `trusted_proxies`.
async fn start_behind(options: Options, trusted_proxies: TrustedProxies) -> Running {
    start_with(options, trusted_proxies, None).await
}

/// Starts a server with the owner and passkeys for `localhost`.
async fn start_with_passkeys() -> Running {
    let relying_party =
        RelyingParty::parse("localhost", &["http://localhost:8470".to_owned()]).unwrap();
    start_with(
        Options {
            tls: false,
            owner: true,
        },
        TrustedProxies::default(),
        Some(relying_party),
    )
    .await
}

async fn start_with(
    options: Options,
    trusted_proxies: TrustedProxies,
    relying_party: Option<RelyingParty>,
) -> Running {
    angelia_tls::install_crypto_provider();
    let dir = TempDir::new();
    let storage: Arc<dyn Storage> = Arc::new(
        SqliteStorage::open(&dir.0.join("coordinator.db"))
            .await
            .unwrap(),
    );
    let setup = accounts(&storage);
    let now = SystemTime::now();
    let StartBootstrap::Generated { token, .. } = setup.start_bootstrap(None, now).await.unwrap()
    else {
        panic!("a fresh database has no owner");
    };
    let bootstrap_token = if options.owner {
        let password = SecretString::from(PASSWORD);
        setup
            .bootstrap_owner(&token, "owner", Some("Owner"), &password, now)
            .await
            .unwrap();
        None
    } else {
        Some(token)
    };

    let (acceptor, certificate) = if options.tls {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate = dir.0.join("cert.pem");
        std::fs::write(&certificate, generated.cert.pem()).unwrap();
        let tls = Tls {
            certificate,
            key: Resolved {
                value: SecretSlice::from(generated.signing_key.serialize_pem().into_bytes()),
                origin: SecretOrigin::File(dir.0.join("key.pem")),
            },
        };
        (
            Some(server::tls::acceptor(&tls).unwrap()),
            Some(generated.cert.der().clone()),
        )
    } else {
        (None, None)
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    let server = Server::new(
        Arc::clone(&storage),
        accounts(&storage),
        acceptor,
        trusted_proxies,
    );
    if let Some(relying_party) = relying_party {
        server.enable_passkeys(Passkeys::new(Arc::clone(&storage), relying_party));
    }
    let task = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    Running {
        address,
        storage,
        bootstrap_token,
        certificate,
        stop: Some(stop),
        task,
        _dir: dir,
    }
}

/// A byte stream to the server, through TLS when it speaks TLS.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

impl Running {
    async fn stream(&self) -> Box<dyn Io> {
        let tcp = TcpStream::connect(self.address).await.unwrap();
        let Some(certificate) = &self.certificate else {
            return Box::new(tcp);
        };
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate.clone()).unwrap();
        let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
        let config = rustls::ClientConfig::builder_with_provider(Arc::clone(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(config));
        let name = ServerName::try_from("localhost").unwrap();
        Box::new(connector.connect(name, tcp).await.unwrap())
    }

    fn host(&self) -> String {
        format!("localhost:{}", self.address.port())
    }

    /// Sends one request and reads the whole answer.
    async fn http(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Answer {
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n",
            self.host()
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(body) = body {
            request.push_str(&format!(
                "content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            ));
        } else {
            request.push_str("\r\n");
        }
        let mut stream = self.stream().await;
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        // A TLS peer may close without close_notify after `connection: close`.
        let _ = stream.read_to_end(&mut raw).await;
        Answer::parse(&String::from_utf8(raw).unwrap())
    }

    async fn post(&self, path: &str, body: Value) -> Answer {
        self.http("POST", path, &[], Some(&body.to_string())).await
    }

    async fn login(&self) -> Answer {
        let answer = self
            .post(
                server::LOGIN_PATH,
                json!({"username": "owner", "password": PASSWORD}),
            )
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer
    }

    async fn token(&self) -> String {
        self.login().await.json()["token"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Opens a WebSocket with `headers` on the upgrade request.
    async fn connect(
        &self,
        headers: &[(&str, &str)],
    ) -> Result<WebSocketStream<Box<dyn Io>>, tungstenite::Error> {
        let scheme = if self.certificate.is_some() {
            "wss"
        } else {
            "ws"
        };
        let mut request = format!("{scheme}://{}{}", self.host(), server::WEBSOCKET_PATH)
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(
                tungstenite::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        client_async(request, self.stream().await)
            .await
            .map(|(socket, _)| socket)
    }

    async fn connect_with(&self, token: &str) -> WebSocketStream<Box<dyn Io>> {
        self.connect(&[("authorization", &format!("Bearer {token}"))])
            .await
            .unwrap()
    }

    async fn stop(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), &mut self.task)
            .await
            .expect("the server stops")
            .unwrap();
    }
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn parse(raw: &str) -> Self {
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Self {
            status,
            headers,
            body: body.to_owned(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(found, _)| found == name)
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

fn request(id: i64, method: &str) -> Message {
    let envelope = json!({
        "version": 1,
        "routing": {"tenant": "default", "kind": method},
        "payload": {"jsonrpc": "2.0", "id": id, "method": method},
    });
    Message::text(envelope.to_string())
}

/// Sends `message` and returns the payload of the answer.
async fn call<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    message: Message,
) -> Value {
    socket.send(message).await.unwrap();
    loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let envelope: Value = serde_json::from_str(text.as_str()).unwrap();
                assert_eq!(envelope["version"], 1);
                return envelope["payload"].clone();
            }
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected message {other:?}"),
        }
    }
}

/// Reads until the server closes and returns its close code.
async fn close_code<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut WebSocketStream<S>) -> u16 {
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
        .expect("the server closes the connection")
}

fn refused_with(result: Result<impl Sized, tungstenite::Error>, status: u16) {
    match result {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status().as_u16(), status),
        Err(other) => panic!("expected HTTP {status}, got {other}"),
        Ok(_) => panic!("expected HTTP {status}, got an upgrade"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthenticated_upgrades_are_refused() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    refused_with(server.connect(&[]).await, 401);
    let unknown = format!("ags_{}", "A".repeat(43));
    refused_with(
        server
            .connect(&[("authorization", &format!("Bearer {unknown}"))])
            .await,
        401,
    );
    refused_with(
        server
            .connect(&[("authorization", "Bearer not-a-token")])
            .await,
        401,
    );

    // A plain GET without a session learns nothing about the upgrade.
    let answer = server.http("GET", server::WEBSOCKET_PATH, &[], None).await;
    assert_eq!(answer.status, 401);
    assert_eq!(answer.header("www-authenticate"), Some("Bearer"));
    assert_eq!(answer.json()["error"], "unauthenticated");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_upgrades_and_speaks_the_envelope() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let login = server.login().await;
    assert_eq!(login.header("cache-control"), Some("no-store"));
    let body = login.json();
    let token = body["token"].as_str().unwrap();
    assert!(token.starts_with("ags_"));
    assert_eq!(body["session"]["tenant"], "default");
    assert_eq!(body["session"]["username"], "owner");
    assert_eq!(body["session"]["display_name"], "Owner");

    let mut socket = server.connect_with(token).await;
    let payload = call(&mut socket, request(1, "account/session")).await;
    assert_eq!(payload["id"], 1);
    assert_eq!(payload["result"], body["session"]);

    let payload = call(&mut socket, request(2, "landing/sign")).await;
    assert_eq!(payload["error"]["code"], error_code::METHOD_NOT_FOUND);
    // A daemon method is routed, and one that names no daemon is refused.
    let payload = call(&mut socket, request(2, "turn/start")).await;
    assert_eq!(payload["error"]["code"], error_code::INVALID_REQUEST);

    let v2 = json!({
        "version": 2,
        "routing": {"tenant": "default", "kind": "account/session"},
        "payload": {"jsonrpc": "2.0", "id": 3, "method": "account/session"},
    });
    let payload = call(&mut socket, Message::text(v2.to_string())).await;
    assert_eq!(payload["id"], 3);
    assert_eq!(payload["error"]["code"], error_code::UNSUPPORTED_VERSION);
    assert_eq!(
        payload["error"]["data"],
        json!({"found": 2, "supported": [1]})
    );

    let payload = call(&mut socket, Message::binary(b"{}".to_vec())).await;
    assert_eq!(payload["error"]["code"], error_code::INVALID_REQUEST);

    // The connection stays open after each error.
    let payload = call(&mut socket, request(4, "account/session")).await;
    assert_eq!(payload["id"], 4);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cookie_works_from_the_same_origin_only() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let login = server.login().await;
    let cookie = login.header("set-cookie").unwrap().to_owned();
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    assert!(!cookie.contains("Secure"), "{cookie}");
    let pair = cookie.split(';').next().unwrap();

    let origin = format!("http://{}", server.host());
    let mut socket = server
        .connect(&[("cookie", pair), ("origin", &origin)])
        .await
        .unwrap();
    assert_eq!(
        call(&mut socket, request(1, "account/session")).await["id"],
        1
    );

    refused_with(
        server
            .connect(&[("cookie", pair), ("origin", "https://elsewhere.example")])
            .await,
        403,
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_logins_are_rate_limited() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    for _ in 0..ADDRESS_BURST {
        let answer = server
            .post(
                server::LOGIN_PATH,
                json!({"username": "owner", "password": "wrong password, long enough"}),
            )
            .await;
        assert_eq!(answer.status, 401, "{}", answer.body);
        assert_eq!(answer.json()["error"], "invalid_credentials");
    }
    let answer = server
        .post(
            server::LOGIN_PATH,
            json!({"username": "owner", "password": PASSWORD}),
        )
        .await;
    assert_eq!(answer.status, 429, "{}", answer.body);
    assert_eq!(answer.json()["error"], "rate_limited");
    let retry: u64 = answer.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=12).contains(&retry), "{retry}");
    server.stop().await;
}

/// Fails logins until the address bucket is empty, then reports whether one
/// more attempt with `forwarded_for` is rate limited.
async fn limited_after_burst(server: &Running, burst_from: &str, then_from: &str) -> bool {
    let wrong = json!({"username": "owner", "password": "wrong password, long enough"}).to_string();
    for _ in 0..ADDRESS_BURST {
        let headers = [("x-forwarded-for", burst_from)];
        let answer = server
            .http("POST", server::LOGIN_PATH, &headers, Some(&wrong))
            .await;
        assert_eq!(answer.status, 401, "{}", answer.body);
    }
    let headers = [("x-forwarded-for", then_from)];
    let answer = server
        .http("POST", server::LOGIN_PATH, &headers, Some(&wrong))
        .await;
    answer.status == 429
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_proxy_gives_each_client_its_own_limit() {
    let options = Options {
        tls: false,
        owner: true,
    };
    let server = start_behind(options, TrustedProxies::parse(&["127.0.0.1"]).unwrap()).await;
    assert!(!limited_after_burst(&server, "203.0.113.1", "203.0.113.2").await);
    assert!(limited_after_burst(&server, "203.0.113.3", "203.0.113.3").await);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logins_and_logouts_are_audited_with_the_forwarded_client_address() {
    let options = Options {
        tls: false,
        owner: true,
    };
    let server = start_behind(options, TrustedProxies::parse(&["127.0.0.1"]).unwrap()).await;
    let from = ("x-forwarded-for", "203.0.113.9");
    let wrong = json!({"username": "nobody", "password": "wrong password, long enough"});
    let answer = server
        .http(
            "POST",
            server::LOGIN_PATH,
            &[from],
            Some(&wrong.to_string()),
        )
        .await;
    assert_eq!(answer.status, 401, "{}", answer.body);
    let right = json!({"username": "owner", "password": PASSWORD}).to_string();
    let answer = server
        .http("POST", server::LOGIN_PATH, &[from], Some(&right))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let token = answer.json()["token"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {token}");
    let headers = [("authorization", bearer.as_str()), from];
    let answer = server
        .http("POST", server::LOGOUT_PATH, &headers, None)
        .await;
    assert_eq!(answer.status, 204, "{}", answer.body);

    let every_time = SystemTime::UNIX_EPOCH..SystemTime::now() + Duration::from_secs(60);
    let events = server.storage.audit_events_between(every_time).await;
    let events = events.unwrap();
    let seen: Vec<_> = events
        .iter()
        .map(|event| (event.action, event.client))
        .collect();
    let client = Some("203.0.113.9".parse().unwrap());
    assert_eq!(
        seen,
        [
            (AuditAction::PasswordLoginFailed, client),
            (AuditAction::PasswordLogin, client),
            (AuditAction::LoggedOut, client),
        ]
    );
    let debug = format!("{events:?}");
    for text in ["nobody", "wrong password", PASSWORD, &token] {
        assert!(!debug.contains(text), "{text} in {debug}");
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forwarded_headers_are_ignored_without_trusted_proxies() {
    let options = Options {
        tls: false,
        owner: true,
    };
    let server = start(options).await;
    assert!(limited_after_burst(&server, "203.0.113.1", "203.0.113.2").await);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_login_requests_are_refused() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let form = server
        .http(
            "POST",
            server::LOGIN_PATH,
            &[("content-type", "application/x-www-form-urlencoded")],
            None,
        )
        .await;
    assert_eq!(form.status, 415);
    let large = "x".repeat(server::MAX_BODY_BYTES);
    let answer = server
        .post(
            server::LOGIN_PATH,
            json!({"username": "owner", "password": large}),
        )
        .await;
    assert_eq!(answer.status, 413);
    let answer = server
        .post(server::LOGIN_PATH, json!({"username": "owner"}))
        .await;
    assert_eq!(answer.status, 400);
    let answer = server.http("GET", server::LOGIN_PATH, &[], None).await;
    assert_eq!(answer.status, 405);
    assert_eq!(answer.header("allow"), Some("POST"));
    assert_eq!(server.http("GET", "/nothing", &[], None).await.status, 404);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bootstrap_creates_the_owner_once_and_logs_in() {
    let server = start(Options {
        tls: false,
        owner: false,
    })
    .await;
    let status = server.http("GET", server::STATUS_PATH, &[], None).await;
    assert_eq!(
        status.json(),
        json!({"protocol_version": 1, "tenant": "default", "owner_exists": false, "passkeys": false})
    );

    let wrong = server
        .post(
            server::BOOTSTRAP_PATH,
            json!({"token": "agb_wrong", "password": PASSWORD}),
        )
        .await;
    assert_eq!(wrong.status, 403);
    assert_eq!(wrong.json()["error"], "invalid_bootstrap_token");

    let token = server
        .bootstrap_token
        .as_ref()
        .unwrap()
        .expose_secret()
        .to_owned();
    let body = json!({"token": token, "password": PASSWORD, "display_name": "First Owner"});
    let created = server.post(server::BOOTSTRAP_PATH, body.clone()).await;
    assert_eq!(created.status, 200, "{}", created.body);
    let created = created.json();
    assert_eq!(created["session"]["username"], "owner");
    assert_eq!(created["session"]["display_name"], "First Owner");
    let mut socket = server
        .connect_with(created["token"].as_str().unwrap())
        .await;
    assert_eq!(
        call(&mut socket, request(1, "account/session")).await["id"],
        1
    );

    let again = server.post(server::BOOTSTRAP_PATH, body).await;
    assert_eq!(again.status, 409);
    assert_eq!(again.json()["error"], "owner_exists");
    let status = server.http("GET", server::STATUS_PATH, &[], None).await;
    assert_eq!(status.json()["owner_exists"], true);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_closes_when_the_session_expires() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    // A login that happened a session lifetime ago, less two seconds.
    let issued = accounts(&server.storage)
        .login(
            "owner",
            &SecretString::from(PASSWORD),
            Ipv4Addr::LOCALHOST.into(),
            SystemTime::now() - SESSION_LIFETIME + Duration::from_secs(2),
        )
        .await
        .unwrap();
    let mut socket = server.connect_with(issued.token.expose_secret()).await;
    assert_eq!(close_code(&mut socket).await, CLOSE_SESSION_EXPIRED);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logout_ends_the_session_and_its_connections() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let token = server.token().await;
    let mut socket = server.connect_with(&token).await;
    assert_eq!(
        call(&mut socket, request(1, "account/session")).await["id"],
        1
    );

    let bearer = format!("Bearer {token}");
    let answer = server
        .http(
            "POST",
            server::LOGOUT_PATH,
            &[("authorization", &bearer)],
            None,
        )
        .await;
    assert_eq!(answer.status, 204);
    assert!(answer.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(close_code(&mut socket).await, CLOSE_LOGGED_OUT);
    refused_with(server.connect(&[("authorization", &bearer)]).await, 401);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_serves_the_same_endpoints() {
    let server = start(Options {
        tls: true,
        owner: true,
    })
    .await;
    let login = server.login().await;
    assert!(login.header("set-cookie").unwrap().contains("; Secure"));
    let token = login.json()["token"].as_str().unwrap().to_owned();
    refused_with(server.connect(&[]).await, 401);
    let mut socket = server.connect_with(&token).await;
    assert_eq!(
        call(&mut socket, request(1, "account/session")).await["id"],
        1
    );

    // A client that speaks plain HTTP to the TLS port gets no answer.
    let mut plain = TcpStream::connect(server.address).await.unwrap();
    plain
        .write_all(b"GET /api/v1/status HTTP/1.1\r\nhost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut raw = Vec::new();
    let _ = plain.read_to_end(&mut raw).await;
    assert!(!String::from_utf8_lossy(&raw).contains("HTTP/1.1 200"));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_connections_as_going_away() {
    let mut server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let token = server.token().await;
    let mut socket = server.connect_with(&token).await;
    server.stop.take().unwrap().send(()).unwrap();
    assert_eq!(close_code(&mut socket).await, u16::from(CloseCode::Away));
    drop(socket);
    tokio::time::timeout(Duration::from_secs(10), &mut server.task)
        .await
        .expect("the server stops")
        .unwrap();
    assert!(TcpStream::connect(server.address).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn passkeys_are_off_without_a_relying_party() {
    let server = start(Options {
        tls: false,
        owner: true,
    })
    .await;
    let status = server.http("GET", server::STATUS_PATH, &[], None).await;
    assert_eq!(status.json()["passkeys"], false);
    let token = server.token().await;
    let bearer = format!("Bearer {token}");
    for (method, path) in [
        ("GET", server::passkey::PASSKEYS_PATH),
        ("POST", server::passkey::LOGIN_OPTIONS_PATH),
        ("POST", server::passkey::REGISTER_OPTIONS_PATH),
        ("POST", server::passkey::REMOVE_PATH),
    ] {
        let answer = server
            .http(method, path, &[("authorization", &bearer)], Some("{}"))
            .await;
        assert_eq!(answer.status, 404, "{path}: {}", answer.body);
        assert_eq!(answer.json()["error"], "passkeys_disabled");
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passkey_registration_needs_the_session_and_the_password_again() {
    let server = start_with_passkeys().await;
    let status = server.http("GET", server::STATUS_PATH, &[], None).await;
    assert_eq!(status.json()["passkeys"], true);

    let password = json!({"password": PASSWORD}).to_string();
    let answer = server
        .http(
            "POST",
            server::passkey::REGISTER_OPTIONS_PATH,
            &[],
            Some(&password),
        )
        .await;
    assert_eq!(answer.status, 401, "{}", answer.body);

    let token = server.token().await;
    let bearer = format!("Bearer {token}");
    let auth = [("authorization", bearer.as_str())];
    let wrong = json!({"password": "wrong password, long enough"}).to_string();
    let answer = server
        .http(
            "POST",
            server::passkey::REGISTER_OPTIONS_PATH,
            &auth,
            Some(&wrong),
        )
        .await;
    assert_eq!(answer.status, 403, "{}", answer.body);
    assert_eq!(answer.json()["error"], "invalid_credentials");

    let answer = server
        .http(
            "POST",
            server::passkey::REGISTER_OPTIONS_PATH,
            &auth,
            Some(&password),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let options = answer.json();
    assert_eq!(options["rp"]["id"], "localhost");
    assert_eq!(options["user"]["name"], "owner");
    assert_eq!(
        options["authenticatorSelection"]["userVerification"],
        "required"
    );
    assert_eq!(answer.header("cache-control"), Some("no-store"));

    // A response for a challenge the coordinator never issued is refused.
    let client_data = json!({
        "type": "webauthn.create",
        "challenge": "AAAAAAAAAAAAAAAAAAAAAA",
        "origin": "http://localhost:8470",
    });
    let response = json!({
        "id": "AAAA",
        "rawId": "AAAA",
        "type": "public-key",
        "response": {
            "clientDataJSON": base64url(client_data.to_string().as_bytes()),
            "attestationObject": "oA",
        },
    });
    let answer = server
        .http(
            "POST",
            server::passkey::REGISTER_PATH,
            &auth,
            Some(&response.to_string()),
        )
        .await;
    assert_eq!(answer.status, 400, "{}", answer.body);
    assert_eq!(answer.json()["error"], "unknown_challenge");

    let answer = server
        .http("GET", server::passkey::PASSKEYS_PATH, &auth, None)
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.json(), json!({"passkeys": []}));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_passkey_logins_are_rate_limited_with_password_logins() {
    let server = start_with_passkeys().await;
    let answer = server
        .http("POST", server::passkey::LOGIN_OPTIONS_PATH, &[], Some("{}"))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let options = answer.json();
    assert_eq!(options["rpId"], "localhost");
    assert_eq!(options["allowCredentials"], json!([]));

    let client_data = json!({
        "type": "webauthn.get",
        "challenge": options["challenge"],
        "origin": "http://localhost:8470",
    });
    let forged = json!({
        "id": "AAAA",
        "rawId": "AAAA",
        "type": "public-key",
        "response": {
            "clientDataJSON": base64url(client_data.to_string().as_bytes()),
            "authenticatorData": "AAAA",
            "signature": "AAAA",
            "userHandle": null,
        },
    })
    .to_string();
    for _ in 0..ADDRESS_BURST {
        let answer = server
            .http(
                "POST",
                server::passkey::PASSKEY_LOGIN_PATH,
                &[],
                Some(&forged),
            )
            .await;
        assert_eq!(answer.status, 401, "{}", answer.body);
        assert_eq!(answer.json()["error"], "invalid_passkey");
    }
    for path in [
        server::passkey::LOGIN_OPTIONS_PATH,
        server::passkey::PASSKEY_LOGIN_PATH,
    ] {
        let answer = server.http("POST", path, &[], Some(&forged)).await;
        assert_eq!(answer.status, 429, "{path}: {}", answer.body);
        assert!(answer.header("retry-after").is_some());
    }
    let answer = server
        .post(
            server::LOGIN_PATH,
            json!({"username": "owner", "password": PASSWORD}),
        )
        .await;
    assert_eq!(answer.status, 429, "{}", answer.body);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_options_have_their_own_limit_per_address() {
    let server = start_with_passkeys().await;
    for _ in 0..OPTIONS_BURST {
        let answer = server
            .http("POST", server::passkey::LOGIN_OPTIONS_PATH, &[], Some("{}"))
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
    }
    let answer = server
        .http("POST", server::passkey::LOGIN_OPTIONS_PATH, &[], Some("{}"))
        .await;
    assert_eq!(answer.status, 429, "{}", answer.body);
    assert_eq!(answer.json()["error"], "rate_limited");
    assert!(answer.header("retry-after").is_some());

    // Password logins and registration options are not charged for them.
    let token = server.token().await;
    let bearer = format!("Bearer {token}");
    let password = json!({"password": PASSWORD}).to_string();
    let answer = server
        .http(
            "POST",
            server::passkey::REGISTER_OPTIONS_PATH,
            &[("authorization", &bearer)],
            Some(&password),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passkey_removal_needs_the_session_and_the_password_again() {
    let server = start_with_passkeys().await;
    let body = json!({"id": "AAAA", "password": PASSWORD}).to_string();
    let answer = server
        .http("POST", server::passkey::REMOVE_PATH, &[], Some(&body))
        .await;
    assert_eq!(answer.status, 401, "{}", answer.body);

    let token = server.token().await;
    let bearer = format!("Bearer {token}");
    let auth = [("authorization", bearer.as_str())];
    let wrong = json!({"id": "AAAA", "password": "wrong password, long enough"}).to_string();
    let answer = server
        .http("POST", server::passkey::REMOVE_PATH, &auth, Some(&wrong))
        .await;
    assert_eq!(answer.status, 403, "{}", answer.body);
    assert_eq!(answer.json()["error"], "invalid_credentials");

    for id in ["AAAA", "not base64url!"] {
        let body = json!({"id": id, "password": PASSWORD}).to_string();
        let answer = server
            .http("POST", server::passkey::REMOVE_PATH, &auth, Some(&body))
            .await;
        assert_eq!(answer.status, 404, "{id}: {}", answer.body);
        assert_eq!(answer.json()["error"], "unknown_passkey");
    }

    // Wrong passwords drain the login limits, as they do for a login.
    for _ in 1..ADDRESS_BURST {
        let answer = server
            .http("POST", server::passkey::REMOVE_PATH, &auth, Some(&wrong))
            .await;
        assert_eq!(answer.status, 403, "{}", answer.body);
    }
    let answer = server
        .http("POST", server::passkey::REMOVE_PATH, &auth, Some(&body))
        .await;
    assert_eq!(answer.status, 429, "{}", answer.body);
    server.stop().await;
}

fn base64url(bytes: &[u8]) -> String {
    use base64ct::{Base64UrlUnpadded, Encoding as _};
    Base64UrlUnpadded::encode_string(bytes)
}
