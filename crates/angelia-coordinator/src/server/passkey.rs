//! The passkey endpoints of ADR 0050.
//!
//! Registration takes the session as the other owner endpoints do, and its
//! options request asks for the password again, so a stolen session token
//! cannot add a passkey that outlives the session. Removal asks for the
//! password as well, so a stolen session token cannot take the owner's
//! passkeys away. Login takes no session and answers as a password login
//! does, with the session token and cookie.
//!
//! | Method | Path | Caller | Purpose |
//! | --- | --- | --- | --- |
//! | `GET` | `/api/v1/passkeys` | session | Lists the user's passkeys |
//! | `POST` | `/api/v1/passkeys/register/options` | session and password | Creation options with a challenge |
//! | `POST` | `/api/v1/passkeys/register` | session | Stores the passkey from the browser's response |
//! | `POST` | `/api/v1/passkeys/remove` | session and password | Deletes one of the user's passkeys |
//! | `POST` | `/api/v1/passkeys/login/options` | anyone | Request options with a challenge |
//! | `POST` | `/api/v1/passkeys/login` | anyone | Logs in with the browser's response |
//!
//! Every endpoint answers 404 `passkeys_disabled` while `webauthn.rpId` is unset.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64ct::{Base64UrlUnpadded, Encoding as _};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use super::Server;
use super::http::{self, Body};
use crate::auth::AuthError;
use crate::passkey::{AuthenticationResponse, PasskeyError, Passkeys, RegistrationResponse};
use crate::storage::{Passkey, User};

/// Where a user lists their passkeys, and the prefix of every passkey path.
pub const PASSKEYS_PATH: &str = "/api/v1/passkeys";
pub const REGISTER_OPTIONS_PATH: &str = "/api/v1/passkeys/register/options";
pub const REGISTER_PATH: &str = "/api/v1/passkeys/register";
pub const REMOVE_PATH: &str = "/api/v1/passkeys/remove";
pub const LOGIN_OPTIONS_PATH: &str = "/api/v1/passkeys/login/options";
pub const PASSKEY_LOGIN_PATH: &str = "/api/v1/passkeys/login";

const POST_PATHS: [&str; 5] = [
    REGISTER_OPTIONS_PATH,
    REGISTER_PATH,
    REMOVE_PATH,
    LOGIN_OPTIONS_PATH,
    PASSKEY_LOGIN_PATH,
];

/// Whether `path` belongs to this module.
pub(super) fn handles(path: &str) -> bool {
    path.strip_prefix(PASSKEYS_PATH)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(super) async fn route(
    server: &Arc<Server>,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let known = path == PASSKEYS_PATH || POST_PATHS.contains(&path.as_str());
    if !known {
        return http::error(StatusCode::NOT_FOUND, "not_found", "no such endpoint");
    }
    let Some(passkeys) = server.passkeys.get() else {
        return http::error(
            StatusCode::NOT_FOUND,
            "passkeys_disabled",
            "passkeys are off, since the coordinator has no `webauthn.rpId`",
        );
    };
    match (request.method(), path.as_str()) {
        (&Method::GET, PASSKEYS_PATH) => list(server, passkeys, request).await,
        (&Method::POST, REGISTER_OPTIONS_PATH) => {
            registration_options(server, passkeys, request, peer).await
        }
        (&Method::POST, REGISTER_PATH) => register(server, passkeys, request, peer).await,
        (&Method::POST, REMOVE_PATH) => remove(server, passkeys, request, peer).await,
        (&Method::POST, LOGIN_OPTIONS_PATH) => login_options(server, passkeys, request, peer).await,
        (&Method::POST, PASSKEY_LOGIN_PATH) => login(server, passkeys, request, peer).await,
        (_, PASSKEYS_PATH) => http::method_not_allowed("GET"),
        _ => http::method_not_allowed("POST"),
    }
}

/// A passkey as the endpoints describe it, with times in Unix seconds.
#[derive(Serialize)]
struct PasskeyInfo {
    /// The credential id in unpadded base64url.
    id: String,
    created_at: u64,
    last_used_at: Option<u64>,
}

impl From<&Passkey> for PasskeyInfo {
    fn from(passkey: &Passkey) -> Self {
        Self {
            id: Base64UrlUnpadded::encode_string(&passkey.credential_id),
            created_at: unix_seconds(passkey.created_at),
            last_used_at: passkey.last_used_at.map(unix_seconds),
        }
    }
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Serialize)]
struct PasskeyList {
    passkeys: Vec<PasskeyInfo>,
}

/// `GET /api/v1/passkeys`.
async fn list(server: &Server, passkeys: &Passkeys, request: Request<Incoming>) -> Response<Body> {
    let user = match http::session_user(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    match passkeys.list(&user).await {
        Ok(found) => http::json(
            StatusCode::OK,
            &PasskeyList {
                passkeys: found.iter().map(PasskeyInfo::from).collect(),
            },
        ),
        Err(error) => http::internal(&error),
    }
}

#[derive(Deserialize)]
struct RegistrationOptionsBody {
    password: String,
}

/// Succeeds once `password` is shown to be the session user's. The password
/// is checked under the same limits and with the same check slot as a
/// password login. `action` names the request in the log.
async fn confirm_password(
    server: &Server,
    user: &User,
    password: String,
    client: IpAddr,
    peer: SocketAddr,
    action: &str,
) -> Result<(), Response<Body>> {
    let password = SecretString::from(password);
    let attempt = server
        .limits
        .begin(client, Instant::now())
        .map_err(|refusal| http::refused(refusal, client))?;
    // Only a local user has a password, and it has to be the session's own.
    match server
        .accounts
        .check_password(&user.identity.subject, &password)
        .await
    {
        Ok(found) if found.id == user.id => {
            attempt.succeeded();
            Ok(())
        }
        Ok(_) | Err(AuthError::InvalidCredentials) => {
            tracing::info!(user = %user.id, %client, %peer, action, "refused a passkey request with a wrong password");
            Err(http::error(
                StatusCode::FORBIDDEN,
                "invalid_credentials",
                "the password is wrong",
            ))
        }
        Err(other) => Err(http::internal(&other)),
    }
}

/// `POST /api/v1/passkeys/register/options`.
async fn registration_options(
    server: &Server,
    passkeys: &Passkeys,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let user = match http::session_user(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body: RegistrationOptionsBody = match http::read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) =
        confirm_password(server, &user, body.password, client, peer, "registration").await
    {
        return response;
    }
    match passkeys
        .registration_options(&user, SystemTime::now())
        .await
    {
        Ok(options) => http::json(StatusCode::OK, &options),
        Err(error) => passkey_error(&error),
    }
}

/// `POST /api/v1/passkeys/register`.
async fn register(
    server: &Server,
    passkeys: &Passkeys,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let user = match http::session_user(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body: RegistrationResponse = match http::read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match passkeys
        .register(&user, &body, client, SystemTime::now())
        .await
    {
        Ok(passkey) => {
            tracing::info!(user = %user.id, credential = %Base64UrlUnpadded::encode_string(&passkey.credential_id), %client, %peer, "registered a passkey");
            http::json(StatusCode::CREATED, &PasskeyInfo::from(&passkey))
        }
        Err(error) => {
            tracing::info!(user = %user.id, %error, "refused a passkey registration");
            passkey_error(&error)
        }
    }
}

#[derive(Deserialize)]
struct RemoveBody {
    /// The credential id in unpadded base64url, as the list gives it.
    id: String,
    password: String,
}

/// `POST /api/v1/passkeys/remove`, which answers 204 once the passkey is
/// gone and 404 `unknown_passkey` when the user holds no such passkey.
async fn remove(
    server: &Server,
    passkeys: &Passkeys,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let user = match http::session_user(server, &request).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body: RemoveBody = match http::read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) =
        confirm_password(server, &user, body.password, client, peer, "removal").await
    {
        return response;
    }
    let unknown = || {
        http::error(
            StatusCode::NOT_FOUND,
            "unknown_passkey",
            "the user holds no passkey with this id",
        )
    };
    let Ok(credential_id) = Base64UrlUnpadded::decode_vec(&body.id) else {
        return unknown();
    };
    match passkeys.remove(&user, &credential_id, client).await {
        Ok(()) => {
            tracing::info!(user = %user.id, credential = %body.id, %client, %peer, "removed a passkey");
            http::empty(StatusCode::NO_CONTENT)
        }
        Err(PasskeyError::UnknownCredential) => unknown(),
        Err(error) => http::internal(&error),
    }
}

/// `POST /api/v1/passkeys/login/options`. It is refused while the client
/// could not log in anyway, and each request takes a token from the
/// client's options bucket, since each stores a challenge.
async fn login_options(
    server: &Server,
    passkeys: &Passkeys,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    if let Err(refusal) = server.limits.options(client, Instant::now()) {
        return http::refused(refusal, client);
    }
    match passkeys.login_options(SystemTime::now()).await {
        Ok(options) => http::json(StatusCode::OK, &options),
        Err(error) => passkey_error(&error),
    }
}

/// `POST /api/v1/passkeys/login`, which counts against the login limits as
/// a password login does.
async fn login(
    server: &Server,
    passkeys: &Passkeys,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Response<Body> {
    let client = server
        .trusted_proxies
        .client_address(peer.ip(), request.headers());
    let body: AuthenticationResponse = match http::read_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let attempt = match server.limits.begin_passkey(client, Instant::now()) {
        Ok(attempt) => attempt,
        Err(refusal) => return http::refused(refusal, client),
    };
    let user = match passkeys
        .authenticate(&body, client, SystemTime::now())
        .await
    {
        Ok(user) => user,
        Err(PasskeyError::Storage(error)) => return http::internal(&error),
        Err(error) => {
            tracing::info!(%client, %peer, %error, "refused a passkey login");
            return http::error(
                StatusCode::UNAUTHORIZED,
                "invalid_passkey",
                "the passkey was not accepted",
            );
        }
    };
    attempt.succeeded();
    match server.accounts.issue_session(user, SystemTime::now()).await {
        Ok(issued) => {
            tracing::info!(user = %issued.user.id, %client, %peer, "logged in with a passkey");
            http::logged_in(server, &issued)
        }
        Err(error) => http::internal(&error),
    }
}

/// The answer to a refused registration or options request. The caller is
/// the owner or a client asking for options, so the reason is given.
fn passkey_error(error: &PasskeyError) -> Response<Body> {
    let (status, code) = match error {
        PasskeyError::Busy => {
            let mut response =
                http::error(StatusCode::SERVICE_UNAVAILABLE, "busy", error.to_string());
            response.headers_mut().insert(
                hyper::header::RETRY_AFTER,
                hyper::header::HeaderValue::from(1),
            );
            return response;
        }
        PasskeyError::Exists => (StatusCode::CONFLICT, "passkey_exists"),
        PasskeyError::UnknownChallenge | PasskeyError::WrongCeremony => {
            (StatusCode::BAD_REQUEST, "unknown_challenge")
        }
        PasskeyError::UnknownCredential
        | PasskeyError::CounterRegressed
        | PasskeyError::Invalid(_) => (StatusCode::BAD_REQUEST, "invalid_passkey"),
        PasskeyError::Random(_) | PasskeyError::Storage(_) => return http::internal(error),
    };
    http::error(status, code, error)
}
