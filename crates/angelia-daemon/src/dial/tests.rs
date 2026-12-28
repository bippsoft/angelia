//! The dial-out against a fake coordinator of two replicas behind one
//! forwarding port, which stands in for a load balancer.
//!
//! The replicas share one set of valid tokens, as replicas share the
//! database. Each upgrade takes the next step of a script, which can move the
//! forwarder to the other replica before it acts.

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{
    AUTHORIZATION, CONNECTION, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::*;
use crate::client::{DAEMON_TOKEN_PATH, DAEMON_WEBSOCKET_PATH, ENROLL_PATH};
use crate::enroll::TOKEN_FILE;
use crate::enroll::hold::Hold;

const FAST: Timing = Timing {
    ping_interval: Duration::from_millis(20),
    silence_limit: Duration::from_millis(500),
    backoff_first: Duration::from_millis(20),
    backoff_cap: Duration::from_millis(100),
    stable_after: Duration::from_secs(1),
    rotation_interval: Duration::from_secs(3600),
    rotation_retry: Duration::from_secs(3600),
};

/// What a replica does with an upgraded connection.
#[derive(Debug, Clone, Copy)]
enum Then {
    /// Closes with this code.
    Close(u16),
    /// Answers pings, counts them, and records the close code the daemon
    /// sends.
    Hold,
    /// Reads nothing, so pings go unanswered.
    Mute,
    /// Pings every few milliseconds, counts the pongs, and drops the
    /// connection once [`Fake::cut`] is notified.
    Probe,
}

#[derive(Debug, Clone, Copy)]
struct Step {
    /// The replica the forwarder sends new connections to from now on.
    route_to: Option<usize>,
    then: Then,
}

const fn step(then: Then) -> Step {
    Step {
        route_to: None,
        then,
    }
}

#[derive(Default)]
struct Fake {
    tokens: Mutex<HashSet<String>>,
    script: Mutex<VecDeque<Step>>,
    replicas: Mutex<Vec<SocketAddr>>,
    target: Mutex<Option<SocketAddr>>,
    /// The replica and the bearer of each upgrade.
    upgrades: Mutex<Vec<(usize, String)>>,
    /// The close codes the daemon sent on held connections.
    closes: Mutex<Vec<u16>>,
    /// The pings the daemon sent on held connections.
    pings: AtomicUsize,
    rotations: AtomicUsize,
    enrollments: AtomicUsize,
    forwarded: AtomicUsize,
    /// The pongs the daemon sent on probed connections.
    pongs: AtomicUsize,
    cut: Notify,
    /// The daemon's state directory, when the test watches its token.
    state: Mutex<Option<PathBuf>>,
    /// Each valid token the daemon presented and the token on disk then.
    presented: Mutex<Vec<(String, Option<String>)>>,
}

fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body.to_string())));
    *response.status_mut() = status;
    response
}

fn status(status: StatusCode) -> Response<Full<Bytes>> {
    json_response(status, &json!({"error": "refused", "message": "refused"}))
}

impl Fake {
    fn new(tokens: &[&str], script: &[Step]) -> Arc<Self> {
        let fake = Fake::default();
        *fake.tokens.lock().unwrap() = tokens.iter().map(|token| (*token).to_owned()).collect();
        *fake.script.lock().unwrap() = script.iter().copied().collect();
        Arc::new(fake)
    }

    fn bearer(request: &Request<Incoming>) -> Option<String> {
        request
            .headers()
            .get(AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")
            .map(str::to_owned)
    }

    fn valid(&self, request: &Request<Incoming>) -> Option<String> {
        let token =
            Self::bearer(request).filter(|token| self.tokens.lock().unwrap().contains(token))?;
        if let Some(state) = self.state.lock().unwrap().as_ref() {
            let on_disk = fs::read_to_string(state.join(TOKEN_FILE)).ok();
            self.presented
                .lock()
                .unwrap()
                .push((token.clone(), on_disk));
        }
        Some(token)
    }

    fn answer(
        self: &Arc<Self>,
        replica: usize,
        mut request: Request<Incoming>,
    ) -> Response<Full<Bytes>> {
        match (request.method(), request.uri().path()) {
            (&Method::POST, ENROLL_PATH) => {
                self.enrollments.fetch_add(1, Ordering::SeqCst);
                self.tokens
                    .lock()
                    .unwrap()
                    .insert("agd_enrolled".to_owned());
                json_response(
                    StatusCode::OK,
                    &json!({"daemon_id": "d1", "tenant": "default", "token": "agd_enrolled"}),
                )
            }
            (&Method::POST, DAEMON_TOKEN_PATH) => {
                if self.valid(&request).is_none() {
                    return status(StatusCode::UNAUTHORIZED);
                }
                let n = self.rotations.fetch_add(1, Ordering::SeqCst) + 1;
                let token = format!("agd_rotated_{n}");
                self.tokens.lock().unwrap().insert(token.clone());
                json_response(StatusCode::OK, &json!({"daemon_id": "d1", "token": token}))
            }
            (&Method::GET, DAEMON_WEBSOCKET_PATH) => {
                let Some(bearer) = self.valid(&request) else {
                    return status(StatusCode::UNAUTHORIZED);
                };
                let Some(key) = request.headers().get(SEC_WEBSOCKET_KEY) else {
                    return status(StatusCode::BAD_REQUEST);
                };
                let accept = HeaderValue::from_str(&derive_accept_key(key.as_bytes())).unwrap();
                self.upgrades.lock().unwrap().push((replica, bearer));
                let step = self
                    .script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(step(Then::Hold));
                if let Some(next) = step.route_to {
                    *self.target.lock().unwrap() = Some(self.replicas.lock().unwrap()[next]);
                }
                let on_upgrade = hyper::upgrade::on(&mut request);
                let fake = Arc::clone(self);
                tokio::spawn(async move {
                    let Ok(upgraded) = on_upgrade.await else {
                        return;
                    };
                    let mut socket = WebSocketStream::from_raw_socket(
                        TokioIo::new(upgraded),
                        Role::Server,
                        None,
                    )
                    .await;
                    match step.then {
                        Then::Close(code) => {
                            let frame = CloseFrame {
                                code: CloseCode::from(code),
                                reason: Utf8Bytes::from_static("scripted"),
                            };
                            let _ = socket.close(Some(frame)).await;
                            while let Some(Ok(_)) = socket.next().await {}
                        }
                        Then::Hold => {
                            while let Some(Ok(message)) = socket.next().await {
                                match message {
                                    Message::Ping(_) => {
                                        fake.pings.fetch_add(1, Ordering::SeqCst);
                                    }
                                    Message::Close(Some(frame)) => {
                                        fake.closes.lock().unwrap().push(u16::from(frame.code));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Then::Probe => {
                            let (mut sink, mut stream) = socket.split();
                            let mut tick = tokio::time::interval(Duration::from_millis(5));
                            loop {
                                tokio::select! {
                                    _ = tick.tick() => {
                                        let ping = Message::Ping(Default::default());
                                        if sink.send(ping).await.is_err() {
                                            break;
                                        }
                                    }
                                    message = stream.next() => match message {
                                        Some(Ok(Message::Pong(_))) => {
                                            fake.pongs.fetch_add(1, Ordering::SeqCst);
                                        }
                                        Some(Ok(_)) => {}
                                        Some(Err(_)) | None => break,
                                    },
                                    () = fake.cut.notified() => break,
                                }
                            }
                        }
                        Then::Mute => {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            drop(socket);
                        }
                    }
                });
                let mut response = Response::new(Full::new(Bytes::new()));
                *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
                let headers = response.headers_mut();
                headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
                headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
                headers.insert(SEC_WEBSOCKET_ACCEPT, accept);
                response
            }
            _ => status(StatusCode::NOT_FOUND),
        }
    }
}

/// Starts replica `index` of `fake` and returns its address.
async fn replica(fake: &Arc<Fake>, index: usize) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    fake.replicas.lock().unwrap().push(address);
    let fake = Arc::clone(fake);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let fake = Arc::clone(&fake);
            tokio::spawn(async move {
                let service = service_fn(move |request| {
                    let fake = Arc::clone(&fake);
                    async move { Ok::<_, Infallible>(fake.answer(index, request)) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await;
            });
        }
    });
    address
}

/// Starts the forwarding port and returns its address. A connection while
/// no target is set, or while the target refuses, is dropped.
async fn forwarder(fake: &Arc<Fake>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fake = Arc::clone(fake);
    tokio::spawn(async move {
        while let Ok((mut downstream, _)) = listener.accept().await {
            fake.forwarded.fetch_add(1, Ordering::SeqCst);
            let target = *fake.target.lock().unwrap();
            tokio::spawn(async move {
                let Some(target) = target else { return };
                if let Ok(mut upstream) = TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
                }
            });
        }
    });
    address
}

/// A fake coordinator with two replicas, the first one routed to, and the
/// URL of its forwarding port.
async fn coordinator(fake: &Arc<Fake>) -> url::Url {
    let first = replica(fake, 0).await;
    replica(fake, 1).await;
    *fake.target.lock().unwrap() = Some(first);
    let address = forwarder(fake).await;
    url::Url::parse(&format!("http://{address}")).unwrap()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "angelia-daemon-dial-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn options(url: url::Url, dir: &TempDir, token: Option<&str>) -> Options {
    let state_dir = dir.0.join("state");
    if let Some(token) = token {
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(state_dir.join(TOKEN_FILE), token).unwrap();
    }
    let join = dir.0.join("join-token");
    fs::write(&join, "agj_join").unwrap();
    Options {
        coordinator: Coordinator::new(url).unwrap(),
        state_dir,
        join_token_file: Some(join),
        credentials_dir: None,
        name: None,
        agent_dir: None,
        signers_file: None,
        github_token_file: None,
    }
}

fn stored_token(dir: &TempDir) -> String {
    fs::read_to_string(dir.0.join("state").join(TOKEN_FILE)).unwrap()
}

/// Waits until `done` holds, polling every few milliseconds.
async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[test]
fn delays_double_up_to_the_cap_within_the_upper_half() {
    let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
    for ceiling in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
        let ceiling = Duration::from_secs(ceiling);
        let delay = backoff.next_delay();
        assert!(
            delay >= ceiling / 2 && delay <= ceiling,
            "{delay:?} for {ceiling:?}"
        );
    }
    for _ in 0..100 {
        assert!(backoff.next_delay() <= Duration::from_secs(60));
    }
    backoff.reset();
    assert!(backoff.next_delay() <= Duration::from_secs(1));
}

#[test]
fn jitter_spreads_the_delays() {
    let mut seen = HashSet::new();
    for _ in 0..20 {
        let mut backoff = Backoff::new(Duration::from_secs(60), Duration::from_secs(60));
        seen.insert(backoff.next_delay());
    }
    assert!(seen.len() > 1, "{seen:?}");
}

#[test]
fn queued_notifications_go_out_before_the_answer() {
    let (sender, mut notices) = broadcast::channel(2);
    assert_eq!(after_queued(&mut notices, "answer".to_owned()), ["answer"]);

    sender.send("building".to_owned()).unwrap();
    sender.send("ready".to_owned()).unwrap();
    assert_eq!(
        after_queued(&mut notices, "answer".to_owned()),
        ["building", "ready", "answer"]
    );

    // A receiver that lagged behind keeps the newest notifications.
    for notice in ["one", "two", "three"] {
        sender.send(notice.to_owned()).unwrap();
    }
    assert_eq!(
        after_queued(&mut notices, "answer".to_owned()),
        ["two", "three", "answer"]
    );

    drop(sender);
    assert_eq!(after_queued(&mut notices, "answer".to_owned()), ["answer"]);
}

#[tokio::test]
async fn a_lost_connection_reaches_another_replica_with_the_rotated_token() {
    let fake = Fake::new(
        &["agd_first"],
        &[
            Step {
                route_to: Some(1),
                then: Then::Close(1001),
            },
            step(Then::Close(CLOSE_DAEMON_REVOKED)),
        ],
    );
    let url = coordinator(&fake).await;
    let dir = TempDir::new();

    let error = run(
        options(url, &dir, Some("agd_first")),
        FAST,
        std::future::pending(),
    )
    .await
    .unwrap_err();
    assert!(error.is_refusal(), "{error}");
    assert!(error.to_string().contains("code 4003"), "{error}");

    // The daemon rotated once before its first connection and presented the
    // new token to both replicas.
    assert_eq!(fake.rotations.load(Ordering::SeqCst), 1);
    assert_eq!(
        *fake.upgrades.lock().unwrap(),
        [
            (0, "agd_rotated_1".to_owned()),
            (1, "agd_rotated_1".to_owned())
        ]
    );
    assert_eq!(stored_token(&dir), "agd_rotated_1");
}

#[tokio::test]
async fn enrollment_waits_for_the_coordinator_and_a_stop_closes_as_going_away() {
    let fake = Fake::new(&[], &[]);
    let url = coordinator(&fake).await;
    // Nothing answers at first.
    let first = fake.target.lock().unwrap().take();
    let dir = TempDir::new();
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(run(options(url, &dir, None), FAST, async {
        let _ = stopped.await;
    }));

    until("a few refused attempts", || {
        fake.forwarded.load(Ordering::SeqCst) >= 3
    })
    .await;
    assert_eq!(fake.enrollments.load(Ordering::SeqCst), 0);
    *fake.target.lock().unwrap() = first;
    // The fake records an upgrade before it answers it, and a stop that
    // arrives while the daemon still waits for the answer drops the
    // connection without a close frame. A ping comes only from the open
    // connection, so the test waits for one before it stops the daemon.
    until("the first ping", || fake.pings.load(Ordering::SeqCst) > 0).await;
    assert_eq!(fake.enrollments.load(Ordering::SeqCst), 1);
    assert_eq!(stored_token(&dir), "agd_enrolled");

    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
    until("the close frame", || {
        !fake.closes.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(*fake.closes.lock().unwrap(), [1001]);
    // A daemon that has just enrolled has no reason to rotate yet.
    assert_eq!(fake.rotations.load(Ordering::SeqCst), 0);
    assert_eq!(
        *fake.upgrades.lock().unwrap(),
        [(0, "agd_enrolled".to_owned())]
    );
}

#[tokio::test]
async fn a_silent_connection_is_dropped_and_dialed_again() {
    let fake = Fake::new(&["agd_first"], &[step(Then::Mute), step(Then::Hold)]);
    let url = coordinator(&fake).await;
    let dir = TempDir::new();
    let timing = Timing {
        silence_limit: Duration::from_millis(100),
        ..FAST
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(run(options(url, &dir, Some("agd_first")), timing, async {
        let _ = stopped.await;
    }));

    // A slow runner can make the held connection look silent too and add a
    // third connection, which this test does not mind.
    until("the second connection", || {
        fake.upgrades.lock().unwrap().len() >= 2
    })
    .await;
    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
}

#[tokio::test]
async fn rotation_keeps_the_connection() {
    let fake = Fake::new(&["agd_first"], &[step(Then::Hold)]);
    let url = coordinator(&fake).await;
    let dir = TempDir::new();
    // The daemon, the fake and the test share one thread, and a slow runner
    // can stall it. The silence limit is longer than every wait in this
    // test, so no stall can drop the held connection.
    let timing = Timing {
        silence_limit: Duration::from_secs(60),
        rotation_interval: Duration::from_millis(100),
        ..FAST
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(run(options(url, &dir, Some("agd_first")), timing, async {
        let _ = stopped.await;
    }));

    until("the first ping", || fake.pings.load(Ordering::SeqCst) > 0).await;
    // The fake counts a rotation when its request arrives, before the daemon
    // stores the answer, and a stop drops a rotation still in flight. So the
    // test waits for the stored token and not for the count.
    let rotations = fake.rotations.load(Ordering::SeqCst);
    until("two more rotations", || {
        stored_token(&dir)
            .strip_prefix("agd_rotated_")
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| n >= rotations + 2)
    })
    .await;
    // The held connection stayed open through the rotations.
    assert_eq!(fake.upgrades.lock().unwrap().len(), 1);
    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_refused_token_ends_the_run_without_retrying() {
    let fake = Fake::new(&[], &[]);
    let url = coordinator(&fake).await;
    let dir = TempDir::new();
    let error = run(
        options(url, &dir, Some("agd_revoked")),
        FAST,
        std::future::pending(),
    )
    .await
    .unwrap_err();
    assert!(error.is_refusal(), "{error}");
    assert!(
        error.to_string().contains("so the daemon was revoked"),
        "{error}"
    );
    assert_eq!(fake.forwarded.load(Ordering::SeqCst), 1);
    assert!(fake.upgrades.lock().unwrap().is_empty());
}

/// Starts the daemon with `agd_first` against a fake that records the token
/// on disk at each request, and holds the write of `agd_rotated_2`, the
/// first rotation on the open connection.
async fn with_held_rotation(
    script: &[Step],
) -> (
    Arc<Fake>,
    TempDir,
    Arc<Hold>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), EnrollError>>,
) {
    let fake = Fake::new(&["agd_first"], script);
    let url = coordinator(&fake).await;
    let dir = TempDir::new();
    let options = options(url, &dir, Some("agd_first"));
    *fake.state.lock().unwrap() = Some(options.state_dir.clone());
    let hold = Hold::arm(&options.state_dir, b"agd_rotated_2");
    let timing = Timing {
        silence_limit: Duration::from_secs(60),
        rotation_interval: Duration::from_millis(50),
        ..FAST
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(run(options, timing, async {
        let _ = stopped.await;
    }));
    (fake, dir, hold, stop, running)
}

/// Every token the daemon presented was the one on disk at the time.
fn presented_only_stored_tokens(fake: &Fake) {
    let presented = fake.presented.lock().unwrap();
    assert!(!presented.is_empty());
    for (token, on_disk) in presented.iter() {
        assert_eq!(Some(token), on_disk.as_ref(), "{presented:?}");
    }
}

#[tokio::test]
async fn a_ping_is_answered_while_a_rotated_token_is_written() {
    let (fake, dir, hold, stop, running) = with_held_rotation(&[step(Then::Probe)]).await;

    // A write held on the runtime thread would stop the test too, until the
    // hold gives up after 10 s and this wait has timed out.
    until("the held write", || hold.is_holding()).await;
    let pongs = fake.pongs.load(Ordering::SeqCst);
    until("pongs during the write", || {
        fake.pongs.load(Ordering::SeqCst) >= pongs + 3
    })
    .await;
    assert!(hold.is_holding(), "the pongs came after the write");
    assert_eq!(stored_token(&dir), "agd_rotated_1");

    hold.release();
    // The next rotation presents the token the held write stored.
    until("a rotation with the stored token", || {
        fake.presented
            .lock()
            .unwrap()
            .iter()
            .any(|(token, _)| token == "agd_rotated_2")
    })
    .await;
    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
    assert_eq!(fake.upgrades.lock().unwrap().len(), 1);
    presented_only_stored_tokens(&fake);
}

#[tokio::test]
async fn a_rotation_in_flight_outlives_its_connection() {
    let (fake, _dir, hold, stop, running) =
        with_held_rotation(&[step(Then::Probe), step(Then::Hold)]).await;

    until("the held write", || hold.is_holding()).await;
    fake.cut.notify_one();
    hold.release();
    until("the second connection", || {
        fake.upgrades.lock().unwrap().len() >= 2
    })
    .await;
    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
    // The daemon dialed again with the token the dropped connection's
    // rotation stored, and not with the one it held before.
    assert_eq!(fake.upgrades.lock().unwrap()[1].1, "agd_rotated_2");
    presented_only_stored_tokens(&fake);
}
