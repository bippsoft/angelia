//! The WebSocket upgrade and the life of one client connection.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::{SinkExt as _, StreamExt as _};
use hyper::body::Incoming;
use hyper::header::{
    CONNECTION, HeaderMap, HeaderName, HeaderValue, ORIGIN, SEC_WEBSOCKET_ACCEPT,
    SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use hyper::upgrade::Upgraded;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use secrecy::ExposeSecret as _;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::broadcast::error::RecvError;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tracing::Instrument as _;

use super::connections::CLOSE_CLIENT_BEHIND;
use super::http::{self, Body};
use super::rpc::Handled;
use super::{Server, account_session, router, rpc, rules, tasks};
use crate::auth::Session;
use crate::storage::TokenHash;
use crate::tenant;

/// The close code sent when the session expires, so the client logs in again.
pub const CLOSE_SESSION_EXPIRED: u16 = 4001;

/// The close code sent when the session is logged out.
pub const CLOSE_LOGGED_OUT: u16 = 4002;

/// The largest message a client may send. A longer one closes the connection
/// with code 1009.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// How long a close waits for the client to answer it.
pub(super) const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) type Socket = WebSocketStream<TokioIo<Upgraded>>;

/// `GET /api/v1/ws`. A request without a valid session is refused with 401
/// before the handshake is looked at, so nothing about the upgrade is
/// revealed to it.
pub(super) async fn upgrade(
    server: &Arc<Server>,
    mut request: Request<Incoming>,
    permit: Arc<OwnedSemaphorePermit>,
) -> Response<Body> {
    let headers = request.headers();
    let Some(presented) = http::credential(headers) else {
        return http::unauthorized();
    };
    if presented.from_cookie && !http::same_origin(headers) {
        return http::cross_origin();
    }
    // A browser sends `Origin` on every WebSocket and cannot set
    // `Authorization`, so only a native client meets both conditions.
    let native = !presented.from_cookie && headers.get(ORIGIN).is_none();
    let token = presented.token.expose_secret();
    let session = match server.accounts.session(token, SystemTime::now()).await {
        Ok(Some(session)) => session,
        Ok(None) => return http::unauthorized(),
        Err(error) => return http::internal(&error),
    };

    let headers = request.headers();
    if !has_token(headers, &SEC_WEBSOCKET_VERSION, "13") {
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
    let key = headers.get(SEC_WEBSOCKET_KEY);
    let (Some(key), true, true) = (
        key,
        has_token(headers, &CONNECTION, "upgrade"),
        has_token(headers, &UPGRADE, "websocket"),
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

    let hash = TokenHash::of(token);
    let on_upgrade = hyper::upgrade::on(&mut request);
    let server = Arc::clone(server);
    let span = tracing::info_span!("client", user = %session.user.id);
    tokio::spawn(
        async move {
            match on_upgrade.await {
                Ok(upgraded) => {
                    let config =
                        WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE_BYTES));
                    let socket = WebSocketStream::from_raw_socket(
                        TokioIo::new(upgraded),
                        Role::Server,
                        Some(config),
                    )
                    .await;
                    run(&server, socket, session, hash, native).await;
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

/// Whether a comma-separated header names `token`, ignoring case.
pub(super) fn has_token(headers: &HeaderMap, name: &HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|item| item.trim().eq_ignore_ascii_case(token))
}

/// Answers and routes envelopes until the client leaves or falls behind,
/// the session ends or the server stops.
async fn run(server: &Server, mut socket: Socket, session: Session, hash: TokenHash, native: bool) {
    let mut registration = server
        .client_connections
        .register(tenant::single_tenant(), native);
    tracing::info!(client = %registration.id, native, "client connected");
    let described = account_session(&session.user, session.expires_at);
    let mut revoked = server.revoked.subscribe();
    let mut stopping = server.stopping.subscribe();
    let left = session
        .expires_at
        .duration_since(SystemTime::now())
        .unwrap_or_default();
    let expiry = tokio::time::sleep(left);
    let mut expiry = std::pin::pin!(expiry);

    let close = loop {
        tokio::select! {
            () = &mut expiry => break Some((CloseCode::from(CLOSE_SESSION_EXPIRED), "session expired")),
            revocation = revoked.recv() => match revocation {
                Ok(revoked) if revoked == hash => break Some((CloseCode::from(CLOSE_LOGGED_OUT), "logged out")),
                Ok(_) | Err(RecvError::Closed) => {}
                // Revocations were missed, so ask storage whether this one ended.
                Err(RecvError::Lagged(_)) => match server.storage.session(&hash, SystemTime::now()).await {
                    Ok(Some(_)) => {}
                    Ok(None) => break Some((CloseCode::from(CLOSE_LOGGED_OUT), "logged out")),
                    Err(error) => tracing::warn!(%error, "cannot check the session"),
                },
            },
            () = super::stopped(&mut stopping) => {
                break Some((CloseCode::Away, "the coordinator is shutting down"));
            }
            queued = registration.queue.recv() => match queued {
                Some(text) => {
                    if let Err(error) = socket.send(Message::Text(Utf8Bytes::from(text))).await {
                        tracing::debug!(%error, "cannot write to the client");
                        break None;
                    }
                }
                None => break Some((CloseCode::from(CLOSE_CLIENT_BEHIND), "the client fell behind")),
            },
            message = socket.next() => {
                let reply = match message {
                    None => break None,
                    Some(Err(error)) => {
                        tracing::debug!(%error, "the connection failed");
                        break None;
                    }
                    Some(Ok(Message::Text(text))) => match rpc::handle_text(text.as_str(), &described) {
                        Handled::Answer(reply) => Some(reply),
                        Handled::Route(envelope) => {
                            router::from_client(server, &registration.id, &session.user, envelope).await
                        }
                        Handled::Call(call) if rules::handles(&call.request.method) => {
                            let span = call.span.clone();
                            rules::call(server, &session.user, call).instrument(span).await
                        }
                        Handled::Call(call) => {
                            let span = call.span.clone();
                            tasks::call(server, &registration.id, &session.user, call).instrument(span).await
                        }
                        Handled::Nothing => None,
                    },
                    Some(Ok(Message::Binary(_))) => rpc::handle_binary(),
                    // tungstenite answers pings and closes itself.
                    Some(Ok(_)) => None,
                };
                let Some(reply) = reply else { continue };
                let text = match serde_json::to_string(&reply) {
                    Ok(text) => text,
                    Err(error) => {
                        tracing::error!(%error, "cannot encode an envelope");
                        continue;
                    }
                };
                if let Err(error) = socket.send(Message::Text(Utf8Bytes::from(text))).await {
                    tracing::debug!(%error, "cannot send an answer");
                    break None;
                }
            }
        }
    };

    // Nothing more is queued for a connection that is closing.
    drop(registration);
    if let Some((code, reason)) = close {
        tracing::info!(code = u16::from(code), reason, "closing the connection");
        let frame = CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        };
        if socket.close(Some(frame)).await.is_ok() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
                while socket.next().await.is_some() {}
            })
            .await;
        }
    }
    tracing::info!("client disconnected");
}
