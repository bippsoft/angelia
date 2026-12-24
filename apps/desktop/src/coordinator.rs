// The connection to the coordinator under ADR 0053. The window loads the
// embedded web build from the app's own origin, where the coordinator's
// cookie and origin check do not apply, so its HTTP requests and its
// WebSocket go through these commands. They send the session token as
// `Authorization: Bearer`, and the token never reaches the webview.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt as _;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager as _, State, Url};
use tokio::sync::mpsc;
use tokio_tungstenite::Connector;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

const TIMEOUT: Duration = Duration::from_secs(30);
/// The close code a browser reports for a connection that ended without one.
const ABNORMAL: u16 = 1006;
/// The answers that carry a new session token.
const LOGIN_PATHS: [&str; 3] = [
    "/api/v1/login",
    "/api/v1/bootstrap",
    "/api/v1/passkeys/login",
];
const LOGOUT_PATH: &str = "/api/v1/logout";

pub struct Coordinator {
    origin: Result<Url, String>,
    http: Result<reqwest::Client, String>,
    tls: Result<Arc<ClientConfig>, String>,
    token: Mutex<Option<String>>,
    sockets: Mutex<HashMap<u32, mpsc::UnboundedSender<Outgoing>>>,
    next_socket: AtomicU32,
}

enum Outgoing {
    Text(String),
    Close(u16, String),
}

/// An HTTP answer, which the page turns back into a `Response`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    status: u16,
    retry_after: Option<String>,
    body: String,
}

/// What a socket reports to the page, as a browser `WebSocket` would.
#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SocketEvent {
    Open,
    Message { text: String },
    Close { code: u16, reason: String },
}

impl Coordinator {
    pub fn new(app: &AppHandle) -> Self {
        let tls = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_platform_verifier())
        .map(|builder| Arc::new(builder.with_no_client_auth()))
        .map_err(|error| error.to_string());
        Self {
            origin: configured_origin(app),
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| error.to_string()),
            tls,
            token: Mutex::new(None),
            sockets: Mutex::new(HashMap::new()),
            next_socket: AtomicU32::new(1),
        }
    }

    fn token(&self) -> Option<String> {
        self.token
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_token(&self, token: Option<String>) {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = token;
    }

    fn sockets(&self) -> std::sync::MutexGuard<'_, HashMap<u32, mpsc::UnboundedSender<Outgoing>>> {
        self.sockets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The coordinator from `ANGELIA_COORDINATOR_URL`, or else from
/// `coordinatorUrl` in `settings.json` in the app's configuration directory.
fn configured_origin(app: &AppHandle) -> Result<Url, String> {
    if let Ok(url) = std::env::var("ANGELIA_COORDINATOR_URL") {
        return parse_origin(&url);
    }
    let file = app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?
        .join("settings.json");
    let missing = || {
        format!(
            "no coordinator is configured, so set ANGELIA_COORDINATOR_URL or coordinatorUrl in {}",
            file.display()
        )
    };
    let text = std::fs::read_to_string(&file).map_err(|_| missing())?;
    let settings: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", file.display()))?;
    parse_origin(settings["coordinatorUrl"].as_str().ok_or_else(missing)?)
}

/// Accepts an `http` or `https` URL that names only a host and a port.
fn parse_origin(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|error| format!("coordinator URL {text}: {error}"))?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if plain {
        Ok(url)
    } else {
        Err(format!(
            "coordinator URL {text} must be http or https with only a host and a port"
        ))
    }
}

/// Removes `token` from a login answer, so the page receives the session alone.
fn take_token(body: &str) -> Option<(String, String)> {
    let mut answer: serde_json::Value = serde_json::from_str(body).ok()?;
    let token = answer
        .as_object_mut()?
        .remove("token")?
        .as_str()?
        .to_owned();
    Some((token, answer.to_string()))
}

fn valid_path(path: &str) -> bool {
    path.starts_with("/api/v1/")
        && path.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"/_-".contains(&byte)
        })
}

#[tauri::command]
pub async fn coordinator_request(
    state: State<'_, Arc<Coordinator>>,
    method: String,
    path: String,
    body: Option<String>,
) -> Result<Answer, String> {
    let origin = state.origin.clone()?;
    if !valid_path(&path) {
        return Err(format!("{path} is not a coordinator API path"));
    }
    let method = match method.as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        _ => return Err(format!("{method} is not a coordinator API method")),
    };
    let url = origin.join(&path).map_err(|error| error.to_string())?;
    let mut request = state.http.as_ref()?.request(method, url);
    if let Some(token) = state.token() {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request
            .header("content-type", "application/json")
            .body(body);
    }
    let sent = request.send().await;
    if path == LOGOUT_PATH {
        state.set_token(None);
    }
    let response = sent.map_err(|error| error.to_string())?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut body = response.text().await.map_err(|error| error.to_string())?;
    if status.is_success() && LOGIN_PATHS.contains(&path.as_str()) {
        let (token, rest) = take_token(&body).ok_or("the login answer carries no token")?;
        state.set_token(Some(token));
        body = rest;
    }
    Ok(Answer {
        status: status.as_u16(),
        retry_after,
        body,
    })
}

/// Opens the WebSocket of the configured coordinator and returns its id.
/// Events arrive on `events`, and the last is always a close.
#[tauri::command]
pub fn coordinator_connect(
    state: State<'_, Arc<Coordinator>>,
    events: Channel<SocketEvent>,
) -> Result<u32, String> {
    let mut url = state
        .origin
        .clone()?
        .join("/api/v1/ws")
        .map_err(|error| error.to_string())?;
    let connector = if url.scheme() == "https" {
        Connector::Rustls(state.tls.clone()?)
    } else {
        Connector::Plain
    };
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| "the WebSocket URL is invalid")?;
    let token = state.token();
    let id = state.next_socket.fetch_add(1, Ordering::Relaxed);
    let (sender, outgoing) = mpsc::unbounded_channel();
    state.sockets().insert(id, sender);
    let coordinator = Arc::clone(&state);
    tauri::async_runtime::spawn(async move {
        let (code, reason) = run_socket(url, token, connector, outgoing, &events).await;
        coordinator.sockets().remove(&id);
        let _ = events.send(SocketEvent::Close { code, reason });
    });
    Ok(id)
}

#[tauri::command]
pub fn coordinator_send(
    state: State<'_, Arc<Coordinator>>,
    id: u32,
    text: String,
) -> Result<(), String> {
    let sockets = state.sockets();
    let socket = sockets.get(&id).ok_or("the socket is closed")?;
    socket
        .send(Outgoing::Text(text))
        .map_err(|_| "the socket is closed".to_owned())
}

#[tauri::command]
pub fn coordinator_close(state: State<'_, Arc<Coordinator>>, id: u32, code: u16, reason: String) {
    if let Some(socket) = state.sockets().get(&id) {
        let _ = socket.send(Outgoing::Close(code, reason));
    }
}

async fn run_socket(
    url: Url,
    token: Option<String>,
    connector: Connector,
    mut outgoing: mpsc::UnboundedReceiver<Outgoing>,
    events: &Channel<SocketEvent>,
) -> (u16, String) {
    let mut request = match url.as_str().into_client_request() {
        Ok(request) => request,
        Err(error) => return (ABNORMAL, error.to_string()),
    };
    if let Some(token) = token {
        match HeaderValue::from_str(&format!("Bearer {token}")) {
            Ok(value) => request.headers_mut().insert(AUTHORIZATION, value),
            Err(error) => return (ABNORMAL, error.to_string()),
        };
    }
    let opened = tokio::time::timeout(
        TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(request, None, true, Some(connector)),
    )
    .await;
    let stream = match opened {
        Ok(Ok((stream, _))) => stream,
        Ok(Err(error)) => return (ABNORMAL, error.to_string()),
        Err(_) => {
            return (
                ABNORMAL,
                "the coordinator did not answer the upgrade in time".to_owned(),
            );
        }
    };
    let _ = events.send(SocketEvent::Open);
    let (mut sink, mut source) = stream.split();
    loop {
        tokio::select! {
            message = source.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let _ = events.send(SocketEvent::Message { text: text.to_string() });
                }
                Some(Ok(Message::Close(frame))) => {
                    return frame.map_or((1005, String::new()), |frame| {
                        (frame.code.into(), frame.reason.to_string())
                    });
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return (ABNORMAL, error.to_string()),
                None => return (ABNORMAL, "the connection ended".to_owned()),
            },
            command = outgoing.recv() => match command {
                Some(Outgoing::Text(text)) => {
                    if let Err(error) = sink.send(Message::Text(text.into())).await {
                        return (ABNORMAL, error.to_string());
                    }
                }
                // The loop goes on reading until the coordinator answers the close.
                Some(Outgoing::Close(code, reason)) => {
                    let frame = CloseFrame { code: code.into(), reason: reason.into() };
                    let _ = sink.send(Message::Close(Some(frame))).await;
                }
                None => return (ABNORMAL, "the app dropped the socket".to_owned()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_names_only_a_scheme_a_host_and_a_port() {
        assert!(parse_origin("https://c.example:8470").is_ok());
        assert!(parse_origin("http://127.0.0.1:8470/").is_ok());
        for refused in [
            "ftp://c.example",
            "https://c.example/api",
            "https://c.example/?q=1",
            "https://c.example/#top",
            "https://owner:secret@c.example",
            "c.example:8470",
        ] {
            assert!(parse_origin(refused).is_err(), "{refused} was accepted");
        }
    }

    #[test]
    fn the_token_is_taken_out_of_a_login_answer() {
        let (token, rest) =
            take_token(r#"{"token":"t-1","session":{"username":"owner"}}"#).unwrap();
        assert_eq!(token, "t-1");
        assert_eq!(rest, r#"{"session":{"username":"owner"}}"#);
        assert!(take_token(r#"{"session":{}}"#).is_none());
        assert!(take_token("not json").is_none());
    }

    #[test]
    fn only_api_paths_reach_the_coordinator() {
        assert!(valid_path("/api/v1/status"));
        assert!(valid_path("/api/v1/passkeys/login/options"));
        for refused in [
            "/",
            "/api/v2/status",
            "/api/v1/../web",
            "/api/v1/status?x",
            "//other.example/api/v1/",
        ] {
            assert!(!valid_path(refused), "{refused} was accepted");
        }
    }
}
