//! The HTTP endpoints of the client server.
//!
//! Every body is JSON in both directions, and every answer carries
//! `Cache-Control: no-store`, since some carry a session token. An error is
//! `{"error": <code>, "message": <text>}` with a stable snake_case code.

use std::fmt::Display;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{
    self, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, COOKIE, HOST, HeaderMap, HeaderValue, ORIGIN,
    RETRY_AFTER, SET_COOKIE,
};
use hyper::{Method, Request, Response, StatusCode};
use secrecy::{ExposeSecret as _, SecretString};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedSemaphorePermit;

use super::limits::Refusal;
use super::{Server, account_session, daemon, passkey, web, ws};
use crate::auth::{AuthError, DEFAULT_OWNER_SUBJECT, IssuedSession};
use crate::storage::{TokenHash, User};
use crate::tenant;

pub type Body = Full<Bytes>;

pub const STATUS_PATH: &str = "/api/v1/status";
pub const BOOTSTRAP_PATH: &str = "/api/v1/bootstrap";
pub const LOGIN_PATH: &str = "/api/v1/login";
pub const LOGOUT_PATH: &str = "/api/v1/logout";
pub const WEBSOCKET_PATH: &str = "/api/v1/ws";

/// The cookie a login sets, which a browser presents on the upgrade.
pub const SESSION_COOKIE: &str = "angelia_session";

/// The largest request body accepted, which covers a 1024-byte password.
pub const MAX_BODY_BYTES: usize = 8 * 1024;

pub(super) async fn route(
    server: &Arc<Server>,
    request: Request<Incoming>,
    peer: SocketAddr,
    permit: Arc<OwnedSemaphorePermit>,
) -> Response<Body> {
    let path = request.uri().path();
    let method = request.method();
    match (method, path) {
        (&Method::GET, STATUS_PATH) => status(server).await,
        (&Method::POST, BOOTSTRAP_PATH) => bootstrap(server, request, peer).await,
        (&Method::POST, LOGIN_PATH) => login(server, request, peer).await,
        (&Method::POST, LOGOUT_PATH) => logout(server, request, peer).await,
        (&Method::GET, WEBSOCKET_PATH) => ws::upgrade(server, request, permit).await,
        (_, path) if daemon::handles(path) => daemon::route(server, request, permit).await,
        (_, path) if passkey::handles(path) => passkey::route(server, request, peer).await,
        (_, STATUS_PATH | WEBSOCKET_PATH) => method_not_allowed("GET"),
        (_, BOOTSTRAP_PATH | LOGIN_PATH | LOGOUT_PATH) => method_not_allowed("POST"),
        (&Method::GET | &Method::HEAD, _) if web::serves(path) => {
            web::serve(server, &request).await
        }
        _ => error(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

#[derive(Serialize)]
struct Status {
    protocol_version: u64,
    tenant: &'static str,
    owner_exists: bool,
    /// Whether passkeys are on, which `webauthn.rpId` decides under ADR 0050.
    passkeys: bool,
}

/// `GET /api/v1/status`, which tells a client whether to offer first-run setup.
async fn status(server: &Server) -> Response<Body> {
    match server.storage.owner_exists().await {
        Ok(owner_exists) => json(
            StatusCode::OK,
            &Status {
                protocol_version: angelia_protocol::ProtocolVersion::CURRENT.number(),
                tenant: tenant::SINGLE_TENANT,
                owner_exists,
                passkeys: server.passkeys.get().is_some(),
            },
        ),
        Err(error) => internal(&error),
    }
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct BootstrapBody {
    token: String,
    password: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Serialize)]
struct LoggedIn<'a> {
    token: &'a str,
    session: angelia_protocol::method::AccountSession,
}

/// `POST /api/v1/login`.
async fn login(server: &Server, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let body: LoginBody = match read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let password = SecretString::from(body.password);
    let attempt = match server.limits.begin(client, Instant::now()) {
        Ok(attempt) => attempt,
        Err(refusal) => return refused(refusal, client),
    };
    match server
        .accounts
        .login(&body.username, &password, client, SystemTime::now())
        .await
    {
        Ok(issued) => {
            attempt.succeeded();
            tracing::info!(user = %issued.user.id, %client, %peer, "logged in");
            logged_in(server, &issued)
        }
        Err(AuthError::InvalidCredentials) => {
            tracing::info!(%client, %peer, "refused a login with a wrong username or password");
            error(
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                AuthError::InvalidCredentials,
            )
        }
        Err(other) => internal(&other),
    }
}

/// `POST /api/v1/bootstrap`, the first-run setup. It creates the owner with
/// the bootstrap token under ADR 0039 and then logs in as the owner.
async fn bootstrap(
    server: &Server,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let body: BootstrapBody = match read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let token = SecretString::from(body.token);
    let password = SecretString::from(body.password);
    let subject = body.username.as_deref().unwrap_or(DEFAULT_OWNER_SUBJECT);
    let attempt = match server.limits.begin(client, Instant::now()) {
        Ok(attempt) => attempt,
        Err(refusal) => return refused(refusal, client),
    };
    let created = server
        .accounts
        .bootstrap_owner(
            &token,
            subject,
            body.display_name.as_deref(),
            &password,
            SystemTime::now(),
        )
        .await;
    let (status, code) = match &created {
        Ok(_) => (StatusCode::OK, ""),
        Err(AuthError::OwnerExists) => (StatusCode::CONFLICT, "owner_exists"),
        Err(AuthError::NoBootstrapToken) => (StatusCode::FORBIDDEN, "no_bootstrap_token"),
        Err(AuthError::InvalidBootstrapToken) => (StatusCode::FORBIDDEN, "invalid_bootstrap_token"),
        Err(AuthError::BootstrapTokenExpired) => (StatusCode::FORBIDDEN, "bootstrap_token_expired"),
        Err(AuthError::PasswordTooShort | AuthError::PasswordTooLong) => {
            (StatusCode::BAD_REQUEST, "invalid_password")
        }
        Err(other) => return internal(other),
    };
    let owner = match created {
        Ok(owner) => owner,
        Err(refused) => {
            // Only a refused token counts against the limits.
            if status != StatusCode::FORBIDDEN {
                attempt.succeeded();
            }
            tracing::info!(%client, %peer, code, "refused a bootstrap");
            return error(status, code, refused);
        }
    };
    attempt.succeeded();
    tracing::info!(user = %owner.id, subject = %owner.identity.subject, %client, %peer, "created the owner account");
    match server
        .accounts
        .login(subject, &password, client, SystemTime::now())
        .await
    {
        Ok(issued) => logged_in(server, &issued),
        Err(other) => internal(&other),
    }
}

/// `POST /api/v1/logout`, which ends the presented session and closes its
/// open connections.
async fn logout(server: &Server, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let Some(presented) = credential(request.headers()) else {
        return unauthorized();
    };
    if presented.from_cookie && !same_origin(request.headers()) {
        return cross_origin();
    }
    let token = presented.token.expose_secret();
    let ended = server
        .accounts
        .logout(token, client, SystemTime::now())
        .await;
    // A failed logout rolls its deletion back, but an error from the commit
    // itself leaves unknown whether the session is gone, so its connections
    // close in that case too.
    if !matches!(ended, Ok(false)) {
        let _ = server.revoked.send(TokenHash::of(token));
    }
    match ended {
        Ok(true) => tracing::info!(%client, %peer, "logged out"),
        Ok(false) => {}
        Err(other) => return internal(&other),
    }
    let mut response = empty(StatusCode::NO_CONTENT);
    set_cookie(&mut response, "", 0, server.secure());
    response
}

pub(super) fn logged_in(server: &Server, issued: &IssuedSession) -> Response<Body> {
    let token = issued.token.expose_secret();
    let mut response = json(
        StatusCode::OK,
        &LoggedIn {
            token,
            session: account_session(&issued.user, issued.expires_at),
        },
    );
    let max_age = issued
        .expires_at
        .duration_since(SystemTime::now())
        .map_or(0, |left| left.as_secs());
    set_cookie(&mut response, token, max_age, server.secure());
    response
}

/// Sets the session cookie, or clears it with an empty value and no age. It
/// is sent only to the API paths and only on same-site requests.
fn set_cookie(response: &mut Response<Body>, token: &str, max_age: u64, secure: bool) {
    let secure = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{SESSION_COOKIE}={token}; Path=/api/v1; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}"
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
}

/// A session token a request presents.
pub(super) struct Presented {
    pub token: SecretString,
    /// Whether it came from the cookie, which a browser sends on its own and
    /// so needs the origin check.
    pub from_cookie: bool,
}

/// The session token in `Authorization: Bearer`, or else in the session cookie.
pub(super) fn credential(headers: &HeaderMap) -> Option<Presented> {
    if let Some(value) = headers.get(AUTHORIZATION) {
        let value = value.to_str().ok()?;
        let (scheme, token) = value.split_once(' ')?;
        return scheme.eq_ignore_ascii_case("bearer").then(|| Presented {
            token: SecretString::from(token.trim().to_owned()),
            from_cookie: false,
        });
    }
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == SESSION_COOKIE && !value.is_empty()).then(|| Presented {
                token: SecretString::from(value.to_owned()),
                from_cookie: true,
            })
        })
}

/// The user whose valid session a request presents, from `Authorization:
/// Bearer` or from the cookie on a request from the coordinator's own origin.
pub(super) async fn session_user(
    server: &Server,
    request: &Request<Incoming>,
) -> Result<User, Response<Body>> {
    let headers = request.headers();
    let Some(presented) = credential(headers) else {
        return Err(unauthorized());
    };
    if presented.from_cookie && !same_origin(headers) {
        return Err(cross_origin());
    }
    match server
        .accounts
        .session(presented.token.expose_secret(), SystemTime::now())
        .await
    {
        Ok(Some(session)) => Ok(session.user),
        Ok(None) => Err(unauthorized()),
        Err(error) => Err(internal(&error)),
    }
}

/// Whether a browser request comes from a page the coordinator served. A
/// request without `Origin` does not come from a browser page. Without this
/// check a page on another site could open a WebSocket with the cookie.
pub(super) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(Ok(host))) = (origin.to_str(), headers.get(HOST).map(|h| h.to_str()))
    else {
        return false;
    };
    origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
}

/// Reads a JSON body of at most [`MAX_BODY_BYTES`].
pub(super) async fn read_json<T: DeserializeOwned>(
    request: Request<Incoming>,
) -> Result<T, Response<Body>> {
    let is_json = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return Err(error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "the body must be `application/json`",
        ));
    }
    let body = match Limited::new(request.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
    {
        Ok(body) => body.to_bytes(),
        Err(failure) if failure.is::<LengthLimitError>() => {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("the body must be at most {MAX_BODY_BYTES} bytes"),
            ));
        }
        Err(failure) => {
            return Err(error(StatusCode::BAD_REQUEST, "invalid_request", failure));
        }
    };
    // The answer goes only to the client that sent the body, and nothing logs it.
    serde_json::from_slice(&body)
        .map_err(|failure| error(StatusCode::BAD_REQUEST, "invalid_request", failure))
}

pub(super) fn refused(refusal: Refusal, client: IpAddr) -> Response<Body> {
    let (mut response, retry_after) = match refusal {
        Refusal::RateLimited { retry_after } => {
            tracing::warn!(
                %client,
                retry_after_secs = retry_after.as_secs(),
                "refused a login attempt, since too many failed"
            );
            (
                error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "too many attempts failed. Retry later",
                ),
                retry_after.as_secs_f64().ceil() as u64,
            )
        }
        Refusal::Busy => (
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "busy",
                "every password check is in use. Retry shortly",
            ),
            1,
        ),
    };
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(retry_after));
    response
}

pub(super) fn unauthorized() -> Response<Body> {
    let mut response = error(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "a valid session is required. Log in first",
    );
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

pub(super) fn cross_origin() -> Response<Body> {
    error(
        StatusCode::FORBIDDEN,
        "cross_origin",
        "the session cookie is accepted only from the coordinator's own origin",
    )
}

pub(super) fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut response = error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        format!("this endpoint takes {allow}"),
    );
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

pub(super) fn internal(failure: &dyn Display) -> Response<Body> {
    tracing::error!(error = %failure, "request failed");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "the coordinator failed. Its log has the cause",
    )
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
    message: String,
}

pub(super) fn error(status: StatusCode, code: &str, message: impl Display) -> Response<Body> {
    json(
        status,
        &ErrorBody {
            error: code,
            message: message.to_string(),
        },
    )
}

pub(super) fn json<T: Serialize>(status: StatusCode, body: &T) -> Response<Body> {
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    let mut response = Response::new(Full::new(Bytes::from(bytes)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(super) fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn the_bearer_token_wins_over_the_cookie() {
        let found = credential(&headers(&[
            ("authorization", "Bearer ags_one"),
            ("cookie", "angelia_session=ags_two"),
        ]))
        .unwrap();
        assert_eq!(found.token.expose_secret(), "ags_one");
        assert!(!found.from_cookie);
    }

    #[test]
    fn the_cookie_is_found_among_others() {
        let found = credential(&headers(&[(
            "cookie",
            "theme=dark; angelia_session=ags_two; other=1",
        )]))
        .unwrap();
        assert_eq!(found.token.expose_secret(), "ags_two");
        assert!(found.from_cookie);
        assert!(credential(&headers(&[("cookie", "angelia_session=")])).is_none());
        assert!(credential(&headers(&[("authorization", "Basic abc")])).is_none());
        assert!(credential(&headers(&[])).is_none());
    }

    #[test]
    fn origin_must_match_the_host() {
        assert!(same_origin(&headers(&[("host", "c.example:8470")])));
        assert!(same_origin(&headers(&[
            ("host", "c.example:8470"),
            ("origin", "https://c.example:8470"),
        ])));
        assert!(!same_origin(&headers(&[
            ("host", "c.example:8470"),
            ("origin", "https://evil.example"),
        ])));
        assert!(!same_origin(&headers(&[
            ("host", "c.example"),
            ("origin", "null"),
        ])));
        assert!(!same_origin(&headers(&[("origin", "https://c.example")])));
    }
}
