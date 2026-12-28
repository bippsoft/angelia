//! `angelia-daemon run`, the dial-out of ADR 0047.
//!
//! The daemon enrolls when its state directory holds no token, then keeps one
//! WebSocket open to the coordinator. It opens no listening socket. A lost
//! connection is dialed again after a delay that doubles from
//! [`Timing::backoff_first`] up to [`Timing::backoff_cap`], each delay drawn
//! at random from its upper half so that daemons dropped together do not
//! return together. Each attempt opens a new TCP connection, so it can reach
//! another coordinator replica, and every replica accepts the token from the
//! shared database.
//!
//! The daemon pings every [`Timing::ping_interval`] and gives up on a
//! connection that has sent nothing for [`Timing::silence_limit`]. It rotates
//! its token under ADR 0045 before its first connection and then every
//! [`Timing::rotation_interval`] without dropping the connection. The
//! coordinator promotes each new token the next time the daemon presents it,
//! on a reconnect or on the next rotation. The new token is written on a
//! blocking thread while the connection goes on, and the daemon takes it up
//! once it is stored. A rotation still in flight when its connection ends
//! finishes before the next dial.
//!
//! Each envelope the coordinator routes to the daemon is answered by
//! [`rpc::answer`] in a task of its own, so a slow `jj` or `git` holds up
//! neither the pings nor other requests. Answers still running when the
//! connection ends are dropped, since the coordinator has already answered
//! those requests with -32001 under ADR 0051. The registry of ADR 0055, the
//! workspaces of ADR 0057 and the `.envrc` approvals of ADR 0061 are read
//! from the state directory once at the start and kept across connections.
//! The notifications the daemon sends on its own, such as
//! `environment/status` under ADR 0062, go out on the connection open at
//! the time, and those queued when an answer is ready go out before it.
//!
//! On each new connection the daemon reports the state of every task whose
//! agent it supervised since it started, under ADR 0065, which repairs the
//! reports a lost connection missed. On SIGTERM or SIGINT it first stops
//! every agent, and the reports of those stops go out before the close.
//!
//! The run ends on SIGTERM or SIGINT with close code 1001, on a refused
//! token, on close code 4003, and on a problem on this host such as an
//! unwritable state directory.

use std::fmt::Display;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use secrecy::{ExposeSecret as _, SecretString};
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};

use url::Url;

use crate::client::{ClientError, Coordinator, Socket};
use crate::enroll::{self, EnrollError, Options};
use crate::forge::{Forge, github};
use crate::landing;
use crate::repository::Tools;
use crate::rpc::{self, Host};
use crate::secret::{self, SecretError};

/// The close code the coordinator sends when the owner revokes the daemon.
pub const CLOSE_DAEMON_REVOKED: u16 = 4003;

/// How long the daemon waits for the coordinator to answer its close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The intervals of the dial-out. [`Timing::DEFAULT`] is what the daemon runs with.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How often the daemon pings an open connection.
    pub ping_interval: Duration,
    /// How long an open connection may stay silent before the daemon drops it.
    pub silence_limit: Duration,
    /// The longest first delay before dialing again.
    pub backoff_first: Duration,
    /// The longest delay between two attempts.
    pub backoff_cap: Duration,
    /// How long a connection has to last before the delays start over.
    pub stable_after: Duration,
    /// How often the daemon asks for a new token.
    pub rotation_interval: Duration,
    /// How long the daemon waits before it asks again after a failed rotation.
    pub rotation_retry: Duration,
}

impl Timing {
    pub const DEFAULT: Timing = Timing {
        ping_interval: Duration::from_secs(20),
        silence_limit: Duration::from_secs(60),
        backoff_first: Duration::from_secs(1),
        backoff_cap: Duration::from_secs(60),
        stable_after: Duration::from_secs(60),
        rotation_interval: Duration::from_secs(24 * 60 * 60),
        rotation_retry: Duration::from_secs(10 * 60),
    };
}

/// Delays between attempts, doubling up to a cap, with equal jitter.
#[derive(Debug)]
pub struct Backoff {
    first: Duration,
    cap: Duration,
    attempt: u32,
}

impl Backoff {
    pub fn new(first: Duration, cap: Duration) -> Self {
        Self {
            first,
            cap,
            attempt: 0,
        }
    }

    /// The delay before the next attempt, between half of the current
    /// ceiling and the whole of it.
    pub fn next_delay(&mut self) -> Duration {
        let ceiling = self
            .first
            .saturating_mul(2_u32.saturating_pow(self.attempt))
            .min(self.cap);
        self.attempt = self.attempt.saturating_add(1);
        let half = ceiling / 2;
        half + half.mul_f64(unit_random())
    }

    /// Starts the delays over from the first one.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// A random number in `[0, 1)` from the system generator, or one half when
/// the generator fails, since jitter needs no secrecy.
fn unit_random() -> f64 {
    // The top 53 bits fill the mantissa of an `f64` exactly.
    getrandom::u64().map_or(0.5, |bits| (bits >> 11) as f64 / (1_u64 << 53) as f64)
}

/// The keys and the forge the daemon lands with under ADR 0076. Without a
/// GitHub token the daemon has no forge.
fn landing_config(options: &Options) -> Result<landing::Config, EnrollError> {
    let token = secret::read(
        github::TOKEN,
        options.credentials_dir.as_deref(),
        options.github_token_file.as_deref(),
    );
    let forge: Option<Arc<dyn Forge>> = match token {
        Ok(token) => {
            let api = Url::parse(github::API_URL).expect("the GitHub API URL parses");
            let client = github::GitHub::new(api, token)
                .map_err(|error| EnrollError::Config(error.to_string()))?;
            Some(Arc::new(client))
        }
        Err(SecretError::Missing(_)) => None,
        Err(error) => return Err(error.into()),
    };
    Ok(landing::Config {
        signers: options.signers_file.clone(),
        forge,
        ..landing::Config::default()
    })
}

/// How one connection ended.
enum Ended {
    /// SIGTERM or SIGINT arrived, and the daemon closed the connection.
    Stopped,
    /// The connection was lost, and the daemon dials again.
    Lost(String),
    /// The daemon cannot go on.
    Failed(EnrollError),
}

/// Runs until `shutdown` completes, which returns `Ok`, or until the daemon
/// cannot go on.
pub async fn run(
    options: Options,
    timing: Timing,
    shutdown: impl Future<Output = ()>,
) -> Result<(), EnrollError> {
    let tools = Tools {
        agents: options.agent_dir.clone(),
        ..Tools::default()
    };
    let landing = landing_config(&options)?;
    let host = Arc::new(Host::load(&options.state_dir, tools, landing)?);
    // A stop by SIGTERM or SIGINT completes once every agent has stopped.
    let shutdown = async {
        shutdown.await;
        host.agents.shutdown().await;
    };
    let mut shutdown = std::pin::pin!(shutdown);
    let mut dialer = Dialer {
        coordinator: &options.coordinator,
        state: &options.state_dir,
        host: Arc::clone(&host),
        timing,
        backoff: Backoff::new(timing.backoff_first, timing.backoff_cap),
        token: SecretString::from(String::new()),
        rotation_due: Instant::now(),
        rotation: None,
    };
    let url = options.coordinator.url();

    match enroll::read_token(&options.state_dir)? {
        Some(token) => dialer.token = token,
        None => loop {
            let attempt = tokio::select! {
                attempt = enroll::enroll_with_join_token(&options) => attempt,
                () = shutdown.as_mut() => return Ok(()),
            };
            match attempt {
                Ok((daemon_id, token)) => {
                    println!("Enrolled daemon {daemon_id} with {url}.");
                    dialer.token = token;
                    dialer.rotation_due = Instant::now() + timing.rotation_interval;
                    break;
                }
                Err(error) if !error.is_transient() => return Err(error),
                Err(error) => {
                    let what = format!("Cannot enroll with {url}: {error}");
                    if !dialer.wait(what, shutdown.as_mut()).await {
                        return Ok(());
                    }
                }
            }
        },
    }

    loop {
        // A rotation the lost connection left may already be writing its
        // token, so it ends before the daemon dials with the token it holds.
        if let Some(rotation) = dialer.rotation.take() {
            let rotated = tokio::select! {
                rotated = rotation => rotated,
                () = shutdown.as_mut() => return Ok(()),
            };
            dialer.rotated(rotated)?;
        }
        if Instant::now() >= dialer.rotation_due {
            let rotated = tokio::select! {
                rotated = enroll::rotate(dialer.coordinator, dialer.state, &dialer.token) => rotated,
                () = shutdown.as_mut() => return Ok(()),
            };
            dialer.rotated(rotated)?;
        }

        let connected = tokio::select! {
            connected = dialer.coordinator.connect(dialer.token.expose_secret()) => connected,
            () = shutdown.as_mut() => return Ok(()),
        };
        let reason = match connected {
            Ok(socket) => {
                println!("Connected to {url}.");
                let since = Instant::now();
                match dialer.connected(socket, shutdown.as_mut()).await {
                    Ended::Stopped => return Ok(()),
                    Ended::Failed(error) => return Err(error),
                    Ended::Lost(reason) => {
                        if since.elapsed() >= timing.stable_after {
                            dialer.backoff.reset();
                        }
                        format!("Lost the connection to {url}: {reason}")
                    }
                }
            }
            Err(ClientError::Refused(_)) => {
                return Err(enroll::revoked(
                    &options.state_dir,
                    "the coordinator refused the daemon token",
                ));
            }
            Err(error) if !error.is_transient() => return Err(error.into()),
            Err(error) => format!("Cannot connect to {url}: {error}"),
        };
        if !dialer.wait(reason, shutdown.as_mut()).await {
            return Ok(());
        }
    }
}

struct Dialer<'a> {
    coordinator: &'a Coordinator,
    state: &'a Path,
    host: Arc<Host>,
    timing: Timing,
    backoff: Backoff,
    token: SecretString,
    rotation_due: Instant,
    /// The rotation in flight, which outlives the connection it began on.
    rotation: Option<Rotation<'a>>,
}

type Rotation<'a> =
    Pin<Box<dyn Future<Output = Result<(String, SecretString), EnrollError>> + Send + 'a>>;

impl<'a> Dialer<'a> {
    /// Reports `what` and sleeps for the next delay. Returns `false` when
    /// `shutdown` completes first.
    async fn wait(
        &mut self,
        what: impl Display,
        shutdown: Pin<&mut impl Future<Output = ()>>,
    ) -> bool {
        let delay = self.backoff.next_delay();
        eprintln!("{what}. Trying again in {:.1} s.", delay.as_secs_f64());
        tokio::select! {
            () = tokio::time::sleep(delay) => true,
            () = shutdown => false,
        }
    }

    /// Takes the result of a rotation. A transient failure is tried again
    /// after [`Timing::rotation_retry`], and any other failure ends the run.
    fn rotated(
        &mut self,
        rotated: Result<(String, SecretString), EnrollError>,
    ) -> Result<(), EnrollError> {
        match rotated {
            Ok((daemon_id, token)) => {
                println!("Rotated the token of daemon {daemon_id}.");
                self.token = token;
                self.rotation_due = Instant::now() + self.timing.rotation_interval;
                Ok(())
            }
            Err(error) if error.is_transient() => {
                eprintln!(
                    "Cannot rotate the daemon token: {error}. Trying again in {} s.",
                    self.timing.rotation_retry.as_secs()
                );
                self.rotation_due = Instant::now() + self.timing.rotation_retry;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Holds one open connection until it ends.
    async fn connected(
        &mut self,
        mut socket: Socket,
        mut shutdown: Pin<&mut impl Future<Output = ()>>,
    ) -> Ended {
        let interval = self.timing.ping_interval;
        let mut ping = tokio::time::interval_at(Instant::now() + interval, interval);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut heard = Instant::now();
        let mut answers: JoinSet<Option<String>> = JoinSet::new();
        let mut notices = self.host.notices.subscribe();
        self.host.agents.report_again();
        self.host.sessions.send_again();

        loop {
            let rotation = &mut self.rotation;
            tokio::select! {
                () = shutdown.as_mut() => {
                    for text in queued(&mut notices) {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    close(&mut socket, CloseCode::Away, "the daemon is stopping").await;
                    return Ended::Stopped;
                }
                _ = ping.tick() => {
                    let silent = heard.elapsed();
                    if silent >= self.timing.silence_limit {
                        return Ended::Lost(format!(
                            "the coordinator sent nothing for {:.1} s",
                            silent.as_secs_f64()
                        ));
                    }
                    if let Err(error) = socket.send(Message::Ping(Default::default())).await {
                        return Ended::Lost(error.to_string());
                    }
                }
                () = tokio::time::sleep_until(self.rotation_due), if rotation.is_none() => {
                    let (coordinator, state) = (self.coordinator, self.state);
                    let current = SecretString::from(self.token.expose_secret().to_owned());
                    *rotation = Some(Box::pin(async move {
                        enroll::rotate(coordinator, state, &current).await
                    }));
                }
                rotated = async {
                    match rotation.as_mut() {
                        Some(rotation) => rotation.await,
                        None => std::future::pending().await,
                    }
                } => {
                    *rotation = None;
                    if let Err(error) = self.rotated(rotated) {
                        close(&mut socket, CloseCode::Normal, "the daemon cannot go on").await;
                        return Ended::Failed(error);
                    }
                }
                answered = answers.join_next(), if !answers.is_empty() => {
                    match answered {
                        Some(Ok(Some(answer))) => {
                            for text in after_queued(&mut notices, answer) {
                                if let Err(error) = socket.send(Message::Text(text.into())).await {
                                    return Ended::Lost(error.to_string());
                                }
                            }
                        }
                        Some(Err(error)) => eprintln!("A request failed on this daemon: {error}."),
                        Some(Ok(None)) | None => {}
                    }
                }
                notice = notices.recv() => {
                    // A connection that lagged behind misses the oldest
                    // notifications, and the next one tells the client more.
                    if let Ok(notice) = notice
                        && let Err(error) = socket.send(Message::Text(notice.into())).await
                    {
                        return Ended::Lost(error.to_string());
                    }
                }
                message = socket.next() => {
                    heard = Instant::now();
                    match message {
                        None => return Ended::Lost("the connection closed".to_owned()),
                        Some(Err(error)) => return Ended::Lost(error.to_string()),
                        Some(Ok(Message::Close(frame))) => {
                            // tungstenite queued the answering close, and the
                            // next read writes it.
                            let _ = tokio::time::timeout(CLOSE_TIMEOUT, socket.next()).await;
                            return closed_by_coordinator(self.state, frame);
                        }
                        Some(Ok(Message::Text(text))) => {
                            answers.spawn(rpc::answer(self.host.clone(), text.as_str().to_owned()));
                        }
                        Some(Ok(_)) => {}
                    }
                }
            }
        }
    }
}

/// The notifications already queued on `notices`, then `answer`. A request
/// queues its notifications before its answer task ends, so sending them
/// first keeps the last `environment/status` ahead of the answer, which
/// `tokio::select!` alone does not, since it picks among ready branches at
/// random. A lagged receiver skips the notifications it missed.
fn after_queued(notices: &mut broadcast::Receiver<String>, answer: String) -> Vec<String> {
    let mut texts = queued(notices);
    texts.push(answer);
    texts
}

/// The notifications already queued on `notices`. A lagged receiver skips
/// the notifications it missed.
fn queued(notices: &mut broadcast::Receiver<String>) -> Vec<String> {
    let mut texts = Vec::new();
    loop {
        match notices.try_recv() {
            Ok(notice) => texts.push(notice),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
        }
    }
    texts
}

/// What a close frame from the coordinator means for the daemon.
fn closed_by_coordinator(state: &Path, frame: Option<CloseFrame>) -> Ended {
    match frame {
        Some(frame) if u16::from(frame.code) == CLOSE_DAEMON_REVOKED => {
            Ended::Failed(enroll::revoked(
                state,
                "the coordinator closed the connection with code 4003",
            ))
        }
        Some(frame) => Ended::Lost(format!(
            "the coordinator closed the connection with code {}: {}",
            u16::from(frame.code),
            frame.reason
        )),
        None => Ended::Lost("the coordinator closed the connection".to_owned()),
    }
}

/// Sends a close frame and waits a while for the coordinator to answer it.
async fn close(socket: &mut Socket, code: CloseCode, reason: &'static str) {
    let frame = CloseFrame {
        code,
        reason: Utf8Bytes::from_static(reason),
    };
    if socket.close(Some(frame)).await.is_ok() {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
            while let Some(Ok(_)) = socket.next().await {}
        })
        .await;
    }
}

#[cfg(test)]
mod tests;
