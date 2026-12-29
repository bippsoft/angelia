//! The client server of ADR 0043, which serves the login endpoints and
//! JSON-RPC over WebSocket on `listenAddress`.
//!
//! hyper serves HTTP/1.1 on each connection, with TLS from tokio-rustls when
//! `tls.certificate` is set. A client logs in over HTTP and presents the
//! session token on the WebSocket upgrade, either as a bearer token or as the
//! cookie the login sets. The upgrade is refused without a valid session, and
//! the connection is closed when the session expires or is logged out.
//!
//! | Method | Path | Purpose |
//! | --- | --- | --- |
//! | `GET` | `/api/v1/status` | Protocol version, tenant and whether the owner exists |
//! | `POST` | `/api/v1/bootstrap` | Creates the owner with the bootstrap token, then logs in |
//! | `POST` | `/api/v1/login` | Logs in with a username and password |
//! | `POST` | `/api/v1/logout` | Ends the presented session |
//! | `GET` | `/api/v1/ws` | Upgrades to WebSocket for a valid session |
//! | `GET`, `POST` | `/api/v1/passkeys/...` | Passkey registration and login, in [`passkey`] |
//! | `GET`, `HEAD` | any path outside `/api/` | The web client from `ANGELIA_WEB_DIR`, in [`web`] |

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::method::AccountSession;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, watch};
use tokio_rustls::TlsAcceptor;

use crate::auth::Accounts;
use crate::passkey::Passkeys;
use crate::storage::{DaemonId, Storage, TokenHash, User};
use crate::tenant;

pub mod client_address;
pub mod connections;
pub mod daemon;
mod http;
pub mod limits;
pub mod passkey;
pub mod router;
pub mod rpc;
mod rules;
pub mod signing;
mod tasks;
pub mod tls;
pub mod web;
mod ws;

pub use http::{
    BOOTSTRAP_PATH, LOGIN_PATH, LOGOUT_PATH, MAX_BODY_BYTES, SESSION_COOKIE, STATUS_PATH,
    WEBSOCKET_PATH,
};
pub use ws::{CLOSE_LOGGED_OUT, CLOSE_SESSION_EXPIRED, MAX_MESSAGE_BYTES};

/// Connections open at once. A connection beyond this is closed on accept.
pub const MAX_CONNECTIONS: usize = 1024;

/// How long a client may take to send the headers of a request.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a client may take to finish the TLS handshake.
pub const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a shutdown waits for open connections to close.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The state every connection shares.
pub struct Server {
    storage: Arc<dyn Storage>,
    accounts: Accounts,
    limits: limits::LoginLimits,
    trusted_proxies: client_address::TrustedProxies,
    tls: Option<TlsAcceptor>,
    /// Sessions logged out, so their open connections close.
    revoked: broadcast::Sender<TokenHash>,
    /// Daemons revoked, so their open connections close.
    revoked_daemons: broadcast::Sender<DaemonId>,
    /// The open daemon connections of this replica.
    daemon_connections: Arc<connections::DaemonConnections>,
    /// The open client connections of this replica.
    client_connections: Arc<connections::ClientConnections>,
    /// Delivers routed envelopes under ADR 0051.
    router: Arc<dyn router::Router>,
    /// The signing requests relayed under ADR 0072.
    signing: signing::SigningRelay,
    /// The users of the answers to approval requests, kept under ADR 0081.
    answers: rules::Answers,
    /// Becomes `true` when the server stops.
    stopping: watch::Sender<bool>,
    /// One permit per open connection.
    connections: Arc<Semaphore>,
    /// The web build, set once by [`Server::serve_web`].
    web: std::sync::OnceLock<web::WebDir>,
    /// The passkey ceremonies, set once by [`Server::enable_passkeys`].
    passkeys: std::sync::OnceLock<Passkeys>,
}

impl Server {
    /// A server over `storage`, which `accounts` also uses. With `tls` the
    /// listener speaks TLS, and without it plain HTTP for loopback or a
    /// reverse proxy, whose forwarded client address is believed when it is
    /// among `trusted_proxies`.
    pub fn new(
        storage: Arc<dyn Storage>,
        accounts: Accounts,
        tls: Option<TlsAcceptor>,
        trusted_proxies: client_address::TrustedProxies,
    ) -> Arc<Self> {
        let daemon_connections = Arc::new(connections::DaemonConnections::default());
        let client_connections = Arc::new(connections::ClientConnections::default());
        let router = Arc::new(router::InProcess {
            daemons: Arc::clone(&daemon_connections),
            clients: Arc::clone(&client_connections),
        });
        Arc::new(Self {
            storage,
            accounts,
            limits: limits::LoginLimits::new(),
            trusted_proxies,
            tls,
            revoked: broadcast::channel(64).0,
            revoked_daemons: broadcast::channel(64).0,
            daemon_connections,
            client_connections,
            router,
            signing: signing::SigningRelay::default(),
            answers: rules::Answers::default(),
            stopping: watch::Sender::new(false),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            web: std::sync::OnceLock::new(),
            passkeys: std::sync::OnceLock::new(),
        })
    }

    /// Serves the passkey endpoints of ADR 0050 for the relying party
    /// `passkeys` names. Without it they answer 404. A second call is ignored.
    pub fn enable_passkeys(&self, passkeys: Passkeys) {
        let relying_party = passkeys.relying_party();
        tracing::info!(rp_id = %relying_party.id, origins = %relying_party.origins.join(", "), "passkeys are on");
        let _ = self.passkeys.set(passkeys);
    }

    /// Accepts connections on `listener` until `shutdown` completes, then
    /// closes every connection and waits up to [`SHUTDOWN_GRACE`] for them.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, shutdown: impl Future<Output = ()>) {
        let mut shutdown = std::pin::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let Ok(permit) = Arc::clone(&self.connections).try_acquire_owned() else {
                            tracing::warn!(%peer, limit = MAX_CONNECTIONS, "closed a connection, since the limit is open");
                            continue;
                        };
                        tokio::spawn(Arc::clone(&self).connection(stream, peer, permit));
                    }
                    Err(error) => {
                        // Running out of file descriptors fails every accept
                        // until a connection closes, so wait before the next.
                        tracing::warn!(%error, "cannot accept a connection");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
        drop(listener);
        tracing::info!("stopping the server");
        self.stopping.send_replace(true);
        let all = u32::try_from(MAX_CONNECTIONS).unwrap_or(u32::MAX);
        if tokio::time::timeout(SHUTDOWN_GRACE, self.connections.acquire_many(all))
            .await
            .is_err()
        {
            tracing::warn!("some connections did not close in time");
        }
    }

    async fn connection(
        self: Arc<Self>,
        stream: TcpStream,
        peer: SocketAddr,
        permit: OwnedSemaphorePermit,
    ) {
        let permit = Arc::new(permit);
        match self.tls.clone() {
            None => self.http(stream, peer, permit).await,
            Some(acceptor) => {
                match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                    Ok(Ok(stream)) => self.http(stream, peer, permit).await,
                    Ok(Err(error)) => tracing::debug!(%peer, %error, "TLS handshake failed"),
                    Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
                }
            }
        }
    }

    /// Serves HTTP/1.1 on one connection. The permit is shared with a
    /// WebSocket the connection upgrades to, so it counts until both end.
    async fn http<S>(
        self: Arc<Self>,
        stream: S,
        peer: SocketAddr,
        permit: Arc<OwnedSemaphorePermit>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut stopping = self.stopping.subscribe();
        let server = Arc::clone(&self);
        let service = service_fn(move |request| {
            let server = Arc::clone(&server);
            let permit = Arc::clone(&permit);
            async move { Ok::<_, Infallible>(http::route(&server, request, peer, permit).await) }
        });
        let mut builder = http1::Builder::new();
        builder
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_READ_TIMEOUT);
        let connection = builder
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades();
        let mut connection = std::pin::pin!(connection);
        let result = tokio::select! {
            result = connection.as_mut() => result,
            () = stopped(&mut stopping) => {
                connection.as_mut().graceful_shutdown();
                connection.await
            }
        };
        if let Err(error) = result {
            tracing::debug!(%peer, %error, "HTTP connection ended with an error");
        }
    }

    /// The daemons connected to this replica, under ADR 0047.
    pub fn daemon_connections(&self) -> &connections::DaemonConnections {
        &self.daemon_connections
    }

    /// The clients connected to this replica.
    pub fn client_connections(&self) -> &connections::ClientConnections {
        &self.client_connections
    }

    fn secure(&self) -> bool {
        self.tls.is_some()
    }
}

/// Completes once the server is stopping, or once it is gone.
async fn stopped(stopping: &mut watch::Receiver<bool>) {
    // The guard `wait_for` returns is not `Send`, so it is dropped here.
    let _ = stopping.wait_for(|stopping| *stopping).await;
}

/// The description of a session that `account/session` and the login
/// endpoints return.
pub fn account_session(user: &User, expires_at: SystemTime) -> AccountSession {
    AccountSession {
        tenant: tenant::single_tenant(),
        user_id: user.id.to_string(),
        username: user.identity.subject.clone(),
        display_name: user.display_name.clone(),
        expires_at: expires_at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()),
    }
}
