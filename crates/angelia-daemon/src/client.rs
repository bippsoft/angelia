//! The daemon's client for the coordinator's daemon endpoints of ADR 0045.
//!
//! [`Coordinator`] posts JSON over HTTP/1.1 with hyper and opens the daemon
//! WebSocket with tokio-tungstenite. An `https` URL runs both over
//! tokio-rustls with the aws-lc-rs provider of ADR 0034 and the platform
//! certificate verifier. Each connection carries one request, which is all
//! enrollment needs. The dial-out of ADR 0047 in `dial` opens a new
//! connection for each attempt, so each attempt resolves the host again and
//! can reach another coordinator replica.

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt as _;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite};
use url::Url;

/// Where a daemon exchanges its join token.
pub const ENROLL_PATH: &str = "/api/v1/daemon/enroll";

/// Where a daemon asks for a new token.
pub const DAEMON_TOKEN_PATH: &str = "/api/v1/daemon/token";

/// Where a daemon upgrades to WebSocket.
pub const DAEMON_WEBSOCKET_PATH: &str = "/api/v1/daemon";

/// How long one request or upgrade may take, from connect to answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest answer body read.
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// A byte stream to the coordinator, through TLS for an `https` URL.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub type Socket = WebSocketStream<Box<dyn Io>>;

/// Errors from talking to the coordinator. None of them carries a token.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the coordinator URL must use the http:// or https:// scheme")]
    Scheme,

    #[error("the coordinator URL must name a host and nothing after it but `/`")]
    Url,

    #[error("cannot set up TLS: {0}")]
    Tls(#[source] rustls::Error),

    #[error("cannot reach the coordinator at {url}: {source}")]
    Connect {
        url: String,
        #[source]
        source: std::io::Error,
    },

    #[error("the coordinator did not answer within {} seconds", REQUEST_TIMEOUT.as_secs())]
    Timeout,

    #[error("the HTTP exchange with the coordinator failed: {0}")]
    Http(#[from] hyper::Error),

    #[error("the coordinator answered with a body that is not JSON: {0}")]
    Body(String),

    #[error("the coordinator refused the token with HTTP {0}")]
    Refused(u16),

    #[error("the WebSocket upgrade failed: {0}")]
    WebSocket(#[from] Box<tungstenite::Error>),
}

impl ClientError {
    /// Whether the failure lies with the coordinator or the network, so a
    /// later attempt can succeed. A refused token and a bad URL or TLS setup
    /// are not transient.
    pub fn is_transient(&self) -> bool {
        match self {
            ClientError::Connect { .. }
            | ClientError::Timeout
            | ClientError::Http(_)
            | ClientError::Body(_)
            | ClientError::WebSocket(_) => true,
            ClientError::Scheme
            | ClientError::Url
            | ClientError::Tls(_)
            | ClientError::Refused(_) => false,
        }
    }
}

/// An answer to a JSON request.
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub body: Value,
}

impl Answer {
    /// The `message` of an error body, or the status when it has none.
    pub fn message(&self) -> String {
        self.body["message"]
            .as_str()
            .map_or_else(|| self.status.to_string(), str::to_owned)
    }
}

/// The coordinator at one base URL.
pub struct Coordinator {
    url: Url,
    host: String,
    port: u16,
    tls: Option<TlsConnector>,
}

impl Coordinator {
    /// A client for the coordinator at `url`, such as `https://coordinator.example:8470`.
    pub fn new(url: Url) -> Result<Self, ClientError> {
        let secure = match url.scheme() {
            "http" => false,
            "https" => true,
            _ => return Err(ClientError::Scheme),
        };
        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or(ClientError::Url)?;
        let has_extra = url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some();
        if has_extra {
            return Err(ClientError::Url);
        }
        let port = url.port_or_known_default().ok_or(ClientError::Url)?;
        let tls = if secure {
            // The process default provider, which `main` installs under ADR 0034.
            let provider = CryptoProvider::get_default().ok_or(ClientError::Tls(
                rustls::Error::General("no rustls crypto provider is installed".to_owned()),
            ))?;
            let config = ClientConfig::builder_with_provider(Arc::clone(provider))
                .with_safe_default_protocol_versions()
                .and_then(|builder| builder.with_platform_verifier())
                .map_err(ClientError::Tls)?
                .with_no_client_auth();
            Some(TlsConnector::from(Arc::new(config)))
        } else {
            None
        };
        Ok(Self {
            host: host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
            port,
            url,
            tls,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The `Host` header value, which names the port only when the URL does.
    fn authority(&self) -> String {
        match self.url.port() {
            Some(port) => format!("{}:{port}", self.url.host_str().unwrap_or_default()),
            None => self.url.host_str().unwrap_or_default().to_owned(),
        }
    }

    async fn stream(&self) -> Result<Box<dyn Io>, ClientError> {
        let connect_error = |source| ClientError::Connect {
            url: self.url.to_string(),
            source,
        };
        let tcp = TcpStream::connect((self.host.as_str(), self.port))
            .await
            .map_err(connect_error)?;
        let Some(tls) = &self.tls else {
            return Ok(Box::new(tcp));
        };
        let name = ServerName::try_from(self.host.clone()).map_err(|_| ClientError::Url)?;
        Ok(Box::new(
            tls.connect(name, tcp).await.map_err(connect_error)?,
        ))
    }

    /// Posts `body` as JSON, with `bearer` in `Authorization` when given,
    /// and reads the JSON answer.
    pub async fn post(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: &Value,
    ) -> Result<Answer, ClientError> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.post_once(path, bearer, body))
            .await
            .map_err(|_| ClientError::Timeout)?
    }

    async fn post_once(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: &Value,
    ) -> Result<Answer, ClientError> {
        let stream = self.stream().await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = connection.await;
        });

        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HOST, self.authority())
            .header(CONTENT_TYPE, "application/json");
        if let Some(token) = bearer {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request
            .body(Full::new(Bytes::from(body.to_string())))
            .map_err(|_| ClientError::Url)?;
        let response = sender.send_request(request).await?;
        let status = response.status();
        let bytes = Limited::new(response.into_body(), MAX_ANSWER_BYTES)
            .collect()
            .await
            .map_err(|error| ClientError::Body(error.to_string()))?
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|error| ClientError::Body(error.to_string()))?
        };
        Ok(Answer { status, body })
    }

    /// Opens the daemon WebSocket with `token`. A refused token is
    /// [`ClientError::Refused`].
    pub async fn connect(&self, token: &str) -> Result<Socket, ClientError> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.connect_once(token))
            .await
            .map_err(|_| ClientError::Timeout)?
    }

    async fn connect_once(&self, token: &str) -> Result<Socket, ClientError> {
        let scheme = if self.tls.is_some() { "wss" } else { "ws" };
        let mut request = format!("{scheme}://{}{DAEMON_WEBSOCKET_PATH}", self.authority())
            .into_client_request()
            .map_err(|_| ClientError::Url)?;
        let bearer =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| ClientError::Url)?;
        request.headers_mut().insert(AUTHORIZATION, bearer);
        match client_async(request, self.stream().await?).await {
            Ok((socket, _)) => Ok(socket),
            Err(tungstenite::Error::Http(response))
                if response.status() == StatusCode::UNAUTHORIZED =>
            {
                Err(ClientError::Refused(response.status().as_u16()))
            }
            Err(error) => Err(ClientError::WebSocket(Box::new(error))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Result<Coordinator, ClientError> {
        Coordinator::new(Url::parse(url).unwrap())
    }

    #[test]
    fn the_url_names_a_host_and_nothing_more() {
        let plain = parse("http://127.0.0.1:8470").unwrap();
        assert_eq!((plain.host.as_str(), plain.port), ("127.0.0.1", 8470));
        assert_eq!(plain.authority(), "127.0.0.1:8470");
        assert!(plain.tls.is_none());

        angelia_tls::install_crypto_provider();
        let secure = parse("https://coordinator.example/").unwrap();
        assert_eq!(secure.port, 443);
        assert_eq!(secure.authority(), "coordinator.example");
        assert!(secure.tls.is_some());

        let v6 = parse("http://[::1]:8470").unwrap();
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.authority(), "[::1]:8470");

        for url in [
            "ftp://coordinator.example",
            "http://coordinator.example/api",
            "http://coordinator.example/?a=1",
            "http://user@coordinator.example",
        ] {
            assert!(parse(url).is_err(), "{url}");
        }
    }
}
