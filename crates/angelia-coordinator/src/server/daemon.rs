//! The daemon enrollment endpoints and the daemon connection of ADR 0045.
//!
//! The owner's endpoints take the session as the client endpoints of
//! ADR 0043 do, from `Authorization: Bearer` or the session cookie from the
//! coordinator's own origin. The daemon's endpoints take a daemon token from
//! `Authorization: Bearer` only, since no browser acts as a daemon.
//!
//! | Method | Path | Caller | Purpose |
//! | --- | --- | --- | --- |
//! | `POST` | `/api/v1/daemons/join-tokens` | owner | Mints a join token |
//! | `GET` | `/api/v1/daemons` | owner | Lists enrolled daemons |
//! | `POST` | `/api/v1/daemons/{id}/revoke` | owner | Revokes a daemon and closes its connections |
//! | `POST` | `/api/v1/daemon/enroll` | daemon | Exchanges a join token for a daemon id and token |
//! | `POST` | `/api/v1/daemon/token` | daemon | Issues a new daemon token, which replaces the old one on first use |
//! | `GET` | `/api/v1/daemon` | daemon | Upgrades to WebSocket for a valid daemon token |
//!
//! The daemon connection authenticates, stays open, answers WebSocket pings
//! and closes with [`CLOSE_DAEMON_REVOKED`] when the owner revokes the
//! daemon. It registers in [`DaemonConnections`](super::connections::DaemonConnections)
//! under ADR 0047, writes what is queued there, closes with
//! [`CLOSE_DAEMON_REPLACED`] when a newer connection of the same daemon
//! replaces it, and drops a daemon that sends nothing for
//! [`DAEMON_SILENCE_LIMIT`]. It hands each envelope the daemon sends to the
//! router of ADR 0051, and when it ends the router answers the client
//! requests it carried and the daemon had not answered.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::TenantId;
use futures_util::{SinkExt as _, StreamExt as _};
use hyper::body::Incoming;
use hyper::header::{
    CONNECTION, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION,
    UPGRADE, WWW_AUTHENTICATE,
};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use secrecy::ExposeSecret as _;
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::broadcast::error::RecvError;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tracing::Instrument as _;

pub use super::connections::CLOSE_DAEMON_REPLACED;
use super::http::{self, Body};
use super::{Server, router, rpc, ws};
use crate::daemons::{Enrollment, EnrollmentError, Permission, authorize};
use crate::storage::{Daemon, DaemonId, RevokeOutcome, User};

/// Where the owner mints join tokens.
pub const JOIN_TOKENS_PATH: &str = "/api/v1/daemons/join-tokens";

/// Where the owner lists daemons. `/api/v1/daemons/{id}/revoke` revokes one.
pub const DAEMONS_PATH: &str = "/api/v1/daemons";

/// Where a daemon exchanges its join token.
pub const ENROLL_PATH: &str = "/api/v1/daemon/enroll";

/// Where a daemon asks for a new token.
pub const DAEMON_TOKEN_PATH: &str = "/api/v1/daemon/token";

/// Where a daemon upgrades to WebSocket.
pub const DAEMON_WEBSOCKET_PATH: &str = "/api/v1/daemon";

/// The close code sent when the owner revokes the daemon.
pub const CLOSE_DAEMON_REVOKED: u16 = 4003;

/// How long a daemon connection may stay silent before it is dropped. The
/// daemon pings every 20 seconds under ADR 0047, and any frame counts.
pub const DAEMON_SILENCE_LIMIT: Duration = Duration::from_secs(60);

const REVOKE_SUFFIX: &str = "/revoke";

/// Whether `path` belongs to this module.
pub(super) fn handles(path: &str) -> bool {
    [DAEMONS_PATH, DAEMON_WEBSOCKET_PATH].iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub(super) async fn route(
    server: &Arc<Server>,
    request: Request<Incoming>,
    permit: Arc<OwnedSemaphorePermit>,
) -> Response<Body> {
    let path = request.uri().path().to_owned();
    match (request.method(), path.as_str()) {
        (&Method::POST, JOIN_TOKENS_PATH) => mint(server, request).await,
        (&Method::GET, DAEMONS_PATH) => list(server, request).await,
        (&Method::POST, ENROLL_PATH) => enroll(server, request).await,
        (&Method::POST, DAEMON_TOKEN_PATH) => rotate(server, request).await,
        (&Method::GET, DAEMON_WEBSOCKET_PATH) => upgrade(server, request, permit).await,
        (&Method::POST, path) if revoke_target(path).is_some() => {
            revoke(server, request, revoke_target(path).unwrap_or_default()).await
        }
        (_, DAEMONS_PATH | DAEMON_WEBSOCKET_PATH) => http::method_not_allowed("GET"),
        (_, JOIN_TOKENS_PATH | ENROLL_PATH | DAEMON_TOKEN_PATH) => http::method_not_allowed("POST"),
        (_, path) if revoke_target(path).is_some() => http::method_not_allowed("POST"),
        _ => http::error(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

/// The id text in `/api/v1/daemons/{id}/revoke`.
fn revoke_target(path: &str) -> Option<&str> {
    path.strip_prefix(DAEMONS_PATH)?
        .strip_prefix('/')?
        .strip_suffix(REVOKE_SUFFIX)
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The owner a request authenticates, holding the permission to manage daemons.
async fn owner(server: &Server, request: &Request<Incoming>) -> Result<User, Response<Body>> {
    let user = http::session_user(server, request).await?;
    if !authorize(&user, Permission::ManageDaemons) {
        return Err(http::error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "managing daemons needs the owner's permission",
        ));
    }
    Ok(user)
}

/// The unrevoked daemon whose token is in `Authorization: Bearer`.
async fn daemon(server: &Server, request: &Request<Incoming>) -> Result<Daemon, Response<Body>> {
    let token = http::credential(request.headers()).filter(|presented| !presented.from_cookie);
    let found = match token {
        None => None,
        Some(presented) => Enrollment::new(Arc::clone(&server.storage))
            .authenticate(presented.token.expose_secret())
            .await
            .map_err(|error| http::internal(&error))?,
    };
    found.ok_or_else(|| {
        let mut response = http::error(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "a valid daemon token is required. Enroll the daemon with a join token first",
        );
        response
            .headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        response
    })
}

#[derive(Serialize)]
struct MintedJoinToken<'a> {
    token: &'a str,
    id: String,
    /// Unix seconds, as `AccountSession.expires_at`.
    expires_at: u64,
}

/// `POST /api/v1/daemons/join-tokens`.
async fn mint(server: &Server, request: Request<Incoming>) -> Response<Body> {
    let user = match owner(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    match Enrollment::new(Arc::clone(&server.storage))
        .mint_join_token(&user, SystemTime::now())
        .await
    {
        Ok(issued) => {
            tracing::info!(user = %user.id, join_token = %issued.id, "minted a join token");
            http::json(
                StatusCode::CREATED,
                &MintedJoinToken {
                    token: issued.token.expose_secret(),
                    id: issued.id.to_string(),
                    expires_at: unix_seconds(issued.expires_at),
                },
            )
        }
        Err(error) => http::internal(&error),
    }
}

#[derive(Serialize)]
struct DaemonBody {
    id: String,
    tenant: String,
    name: Option<String>,
    enrolled_by: String,
    enrolled_at: u64,
    revoked_at: Option<u64>,
    /// Whether the daemon holds a connection to this replica.
    connected: bool,
}

impl DaemonBody {
    fn new(daemon: Daemon, connected: bool) -> Self {
        Self {
            id: daemon.id.to_string(),
            tenant: daemon.tenant,
            name: daemon.name,
            enrolled_by: daemon.enrolled_by.to_string(),
            enrolled_at: unix_seconds(daemon.enrolled_at),
            revoked_at: daemon.revoked_at.map(unix_seconds),
            connected,
        }
    }
}

#[derive(Serialize)]
struct DaemonList {
    daemons: Vec<DaemonBody>,
}

/// `GET /api/v1/daemons`. `connected` reads the registry of this replica,
/// which is where the router of ADR 0051 reaches a daemon from.
async fn list(server: &Server, request: Request<Incoming>) -> Response<Body> {
    if let Err(response) = owner(server, &request).await {
        return response;
    }
    match Enrollment::new(Arc::clone(&server.storage)).daemons().await {
        Ok(daemons) => http::json(
            StatusCode::OK,
            &DaemonList {
                daemons: daemons
                    .into_iter()
                    .map(|daemon| {
                        let connected = server.daemon_connections.is_connected(daemon.id);
                        DaemonBody::new(daemon, connected)
                    })
                    .collect(),
            },
        ),
        Err(error) => http::internal(&error),
    }
}

/// `POST /api/v1/daemons/{id}/revoke`. Revoking a revoked daemon changes
/// nothing and answers as the first revocation did.
async fn revoke(server: &Server, request: Request<Incoming>, id: &str) -> Response<Body> {
    let user = match owner(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let unknown = || {
        http::error(
            StatusCode::NOT_FOUND,
            "unknown_daemon",
            "no daemon has this id",
        )
    };
    let Some(id) = DaemonId::parse(id) else {
        return unknown();
    };
    match Enrollment::new(Arc::clone(&server.storage))
        .revoke(id, &user, SystemTime::now())
        .await
    {
        Ok(RevokeOutcome::Revoked(_)) => {
            let _ = server.revoked_daemons.send(id);
            tracing::info!(user = %user.id, daemon = %id, "revoked a daemon");
            http::empty(StatusCode::NO_CONTENT)
        }
        Ok(RevokeOutcome::AlreadyRevoked(_)) => http::empty(StatusCode::NO_CONTENT),
        Ok(RevokeOutcome::Unknown) => unknown(),
        Err(error) => http::internal(&error),
    }
}

#[derive(Deserialize)]
struct EnrollBody {
    join_token: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Serialize)]
struct Enrolled<'a> {
    daemon_id: String,
    tenant: &'a str,
    token: &'a str,
}

/// `POST /api/v1/daemon/enroll`. A join token carries 256 random bits and
/// costs no password hash, so this endpoint takes no login limit.
async fn enroll(server: &Server, request: Request<Incoming>) -> Response<Body> {
    let body: EnrollBody = match http::read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let enrolled = Enrollment::new(Arc::clone(&server.storage))
        .enroll(&body.join_token, body.name.as_deref(), SystemTime::now())
        .await;
    match enrolled {
        Ok(enrolled) => {
            let daemon = &enrolled.daemon;
            tracing::info!(daemon = %daemon.id, name = daemon.name.as_deref(), "enrolled a daemon");
            http::json(
                StatusCode::OK,
                &Enrolled {
                    daemon_id: daemon.id.to_string(),
                    tenant: &daemon.tenant,
                    token: enrolled.token.expose_secret(),
                },
            )
        }
        Err(error) => {
            let (status, code) = match &error {
                EnrollmentError::InvalidJoinToken => (StatusCode::FORBIDDEN, "invalid_join_token"),
                EnrollmentError::JoinTokenExpired => (StatusCode::FORBIDDEN, "join_token_expired"),
                EnrollmentError::InvalidName => (StatusCode::BAD_REQUEST, "invalid_name"),
                _ => return http::internal(&error),
            };
            tracing::info!(code, "refused an enrollment");
            http::error(status, code, error)
        }
    }
}

#[derive(Serialize)]
struct Rotated<'a> {
    daemon_id: String,
    token: &'a str,
}

/// `POST /api/v1/daemon/token`. The new token is pending, so the presented
/// one keeps working until the daemon first presents the new one.
async fn rotate(server: &Server, request: Request<Incoming>) -> Response<Body> {
    let daemon = match daemon(server, &request).await {
        Ok(daemon) => daemon,
        Err(response) => return response,
    };
    match Enrollment::new(Arc::clone(&server.storage))
        .rotate(daemon.id, SystemTime::now())
        .await
    {
        Ok(token) => {
            tracing::info!(daemon = %daemon.id, "issued a new daemon token");
            http::json(
                StatusCode::OK,
                &Rotated {
                    daemon_id: daemon.id.to_string(),
                    token: token.expose_secret(),
                },
            )
        }
        // The daemon was revoked between the two queries.
        Err(EnrollmentError::UnknownDaemon) => http::unauthorized(),
        Err(error) => http::internal(&error),
    }
}

/// `GET /api/v1/daemon`. A request without a valid daemon token is refused
/// with 401 before the handshake is looked at, as on the client path.
async fn upgrade(
    server: &Arc<Server>,
    mut request: Request<Incoming>,
    permit: Arc<OwnedSemaphorePermit>,
) -> Response<Body> {
    let daemon = match daemon(server, &request).await {
        Ok(daemon) => daemon,
        Err(response) => return response,
    };
    let headers = request.headers();
    if !ws::has_token(headers, &SEC_WEBSOCKET_VERSION, "13") {
        let mut response = http::error(
            StatusCode::UPGRADE_REQUIRED,
            "websocket_version",
            "this server speaks WebSocket version 13",
        );
        response
            .headers_mut()
            .insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
        return response;
    }
    let (Some(key), true, true) = (
        headers.get(SEC_WEBSOCKET_KEY),
        ws::has_token(headers, &CONNECTION, "upgrade"),
        ws::has_token(headers, &UPGRADE, "websocket"),
    ) else {
        return http::error(
            StatusCode::BAD_REQUEST,
            "not_a_websocket_upgrade",
            "this endpoint takes a WebSocket upgrade",
        );
    };
    let Ok(accept) = HeaderValue::from_str(&derive_accept_key(key.as_bytes())) else {
        return http::internal(&"the accept key is not a header value");
    };

    let on_upgrade = hyper::upgrade::on(&mut request);
    let server = Arc::clone(server);
    let span = tracing::info_span!("daemon", daemon = %daemon.id);
    tokio::spawn(
        async move {
            match on_upgrade.await {
                Ok(upgraded) => {
                    let config =
                        WebSocketConfig::default().max_message_size(Some(ws::MAX_MESSAGE_BYTES));
                    let socket = WebSocketStream::from_raw_socket(
                        TokioIo::new(upgraded),
                        Role::Server,
                        Some(config),
                    )
                    .await;
                    run(&server, socket, daemon.id, daemon.tenant.into()).await;
                }
                Err(error) => tracing::debug!(%error, "the upgrade did not complete"),
            }
            drop(permit);
        }
        .instrument(span),
    );

    let mut response = http::empty(StatusCode::SWITCHING_PROTOCOLS);
    let headers = response.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(SEC_WEBSOCKET_ACCEPT, accept);
    response
}

/// Holds a daemon connection until the daemon leaves, falls silent, is
/// replaced or revoked, or the server stops.
async fn run(server: &Server, mut socket: ws::Socket, daemon: DaemonId, tenant: TenantId) {
    let mut registration = server.daemon_connections.register(daemon, tenant.clone());
    let named = angelia_protocol::DaemonId::from(daemon.to_string());
    tracing::info!("daemon connected");
    let mut revoked = server.revoked_daemons.subscribe();
    let mut stopping = server.stopping.subscribe();
    let revoked_close = (CloseCode::from(CLOSE_DAEMON_REVOKED), "daemon revoked");
    let silence = tokio::time::sleep(DAEMON_SILENCE_LIMIT);
    let mut silence = std::pin::pin!(silence);

    let close = loop {
        tokio::select! {
            revocation = revoked.recv() => match revocation {
                Ok(revoked) if revoked == daemon => break Some(revoked_close),
                Ok(_) | Err(RecvError::Closed) => {}
                // Revocations were missed, so ask storage whether this one was revoked.
                Err(RecvError::Lagged(_)) => match server.storage.daemon(daemon).await {
                    Ok(Some(found)) if found.revoked_at.is_none() => {}
                    Ok(_) => break Some(revoked_close),
                    Err(error) => tracing::warn!(%error, "cannot check the daemon"),
                },
            },
            () = super::stopped(&mut stopping) => {
                break Some((CloseCode::Away, "the coordinator is shutting down"));
            }
            queued = registration.queue.recv() => match queued {
                Some(text) => {
                    if let Err(error) = socket.send(Message::Text(Utf8Bytes::from(text))).await {
                        tracing::debug!(%error, "cannot write to the daemon");
                        break None;
                    }
                }
                None => break Some((
                    CloseCode::from(CLOSE_DAEMON_REPLACED),
                    "replaced by a newer connection",
                )),
            },
            () = &mut silence => {
                tracing::info!(
                    seconds = DAEMON_SILENCE_LIMIT.as_secs(),
                    "dropping a daemon connection that sent nothing",
                );
                break None;
            }
            message = socket.next() => {
                silence
                    .as_mut()
                    .reset(tokio::time::Instant::now() + DAEMON_SILENCE_LIMIT);
                match message {
                    None => break None,
                    Some(Err(error)) => {
                        tracing::debug!(%error, "the daemon connection failed");
                        break None;
                    }
                    Some(Ok(Message::Text(text))) => match rpc::decode(text.as_str()) {
                        Ok(envelope) => {
                            router::from_daemon(server, &named, &tenant, &registration.pending, envelope).await;
                        }
                        Err(answer) => {
                            tracing::warn!("answered a daemon message that is not a v1 envelope");
                            let answer = answer.and_then(|answer| serde_json::to_string(&*answer).ok());
                            if let Some(text) = answer
                                && let Err(error) = socket.send(Message::Text(Utf8Bytes::from(text))).await
                            {
                                tracing::debug!(%error, "cannot write to the daemon");
                                break None;
                            }
                        }
                    },
                    Some(Ok(Message::Binary(_))) => {
                        tracing::debug!("ignored a binary message from a daemon");
                    }
                    // tungstenite answers pings and closes itself.
                    Some(Ok(_)) => {}
                }
            },
        }
    };
    // A replaced or revoked connection leaves the registry before its close
    // handshake, so nothing more is queued for it, and the requests it
    // carried are answered for the daemon.
    let pending = Arc::clone(&registration.pending);
    drop(registration);
    router::daemon_gone(server, &pending).await;

    if let Some((code, reason)) = close {
        tracing::info!(
            code = u16::from(code),
            reason,
            "closing the daemon connection"
        );
        let frame = CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        };
        if socket.close(Some(frame)).await.is_ok() {
            let _ = tokio::time::timeout(ws::CLOSE_TIMEOUT, async {
                while socket.next().await.is_some() {}
            })
            .await;
        }
    }
    tracing::info!("daemon disconnected");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_handles_its_paths_only() {
        for path in [
            DAEMONS_PATH,
            JOIN_TOKENS_PATH,
            ENROLL_PATH,
            DAEMON_TOKEN_PATH,
            DAEMON_WEBSOCKET_PATH,
            "/api/v1/daemons/x/revoke",
        ] {
            assert!(handles(path), "{path}");
        }
        for path in ["/api/v1/daemonx", "/api/v1/daemonsx", "/api/v1/ws", "/"] {
            assert!(!handles(path), "{path}");
        }
    }

    #[test]
    fn the_revoke_path_names_one_id() {
        assert_eq!(revoke_target("/api/v1/daemons/abc/revoke"), Some("abc"));
        for path in [
            "/api/v1/daemons//revoke",
            "/api/v1/daemons/a/b/revoke",
            "/api/v1/daemons/abc",
            "/api/v1/daemons/revoke",
        ] {
            assert_eq!(revoke_target(path), None, "{path}");
        }
    }
}
