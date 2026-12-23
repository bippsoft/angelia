//! `angelia-daemon enroll`, the smallest client that proves enrollment
//! under ADR 0045, and the enrollment and rotation that `angelia-daemon run`
//! of ADR 0047 shares with it.
//!
//! A daemon without a token in its state directory reads the join token,
//! exchanges it for a daemon id and a daemon token, and stores both. A daemon
//! that holds a token asks the coordinator for a new one and stores it in
//! place of the old one. Either way it then connects once to the daemon
//! WebSocket, sends a ping, waits for the pong and closes.
//!
//! The coordinator keeps the old token valid until the daemon first presents
//! the new one, so the token on disk works at every moment. Before the new
//! token is written the old one works, and after it is written the new one
//! does. A crash between the two leaves the old one, which still works.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use futures_util::{SinkExt as _, StreamExt as _};
use hyper::StatusCode;
use secrecy::{ExposeSecret as _, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use crate::client::{
    ClientError, Coordinator, DAEMON_TOKEN_PATH, ENROLL_PATH, REQUEST_TIMEOUT, Socket,
};

/// The file in the state directory holding the daemon token, mode 0600.
pub const TOKEN_FILE: &str = "daemon-token";

/// The file in the state directory describing the enrollment, mode 0600.
pub const ENROLLMENT_FILE: &str = "enrollment.json";

/// The systemd credential holding the join token, under ADR 0012.
pub const JOIN_TOKEN_CREDENTIAL: &str = "joinToken";

const PING: &[u8] = b"angelia-daemon";

/// Why enrollment did not complete. None of the variants carries a token.
#[derive(Debug, thiserror::Error)]
pub enum EnrollError {
    #[error(
        "no join token found. Pass the systemd credential `{JOIN_TOKEN_CREDENTIAL}` or --join-token-file"
    )]
    NoJoinToken,

    #[error("`--join-token-file` must be an absolute path outside /nix/store")]
    JoinTokenPath,

    #[error("cannot read the join token from {}: {source}", path.display())]
    ReadJoinToken {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("the join token in {} is empty or not UTF-8", path.display())]
    EmptyJoinToken { path: PathBuf },

    #[error("cannot use the state directory {}: {source}", path.display())]
    State {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// The coordinator refused a token, so retrying cannot help.
    #[error("{0}")]
    Refused(String),

    #[error("the coordinator answered {status}: {message}")]
    Unexpected { status: StatusCode, message: String },

    #[error("the coordinator did not answer the ping")]
    NoPong,

    #[error(transparent)]
    Client(#[from] ClientError),
}

impl EnrollError {
    /// Whether the coordinator refused a token, which the unit does not retry.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            EnrollError::Refused(_) | EnrollError::Client(ClientError::Refused(_))
        )
    }

    /// Whether a later attempt can succeed without the operator, since the
    /// coordinator or the path to it failed. A refusal and a problem on this
    /// host are not transient.
    pub fn is_transient(&self) -> bool {
        match self {
            EnrollError::Unexpected { .. } | EnrollError::NoPong => true,
            EnrollError::Client(error) => error.is_transient(),
            EnrollError::NoJoinToken
            | EnrollError::JoinTokenPath
            | EnrollError::ReadJoinToken { .. }
            | EnrollError::EmptyJoinToken { .. }
            | EnrollError::State { .. }
            | EnrollError::Refused(_) => false,
        }
    }
}

/// What `enroll` was given.
pub struct Options {
    pub coordinator: Coordinator,
    pub state_dir: PathBuf,
    pub join_token_file: Option<PathBuf>,
    pub credentials_dir: Option<PathBuf>,
    pub name: Option<String>,
}

/// What the state directory records about the enrollment.
#[derive(Debug, Serialize, Deserialize)]
pub struct Enrollment {
    pub coordinator: String,
    pub daemon_id: String,
    pub tenant: String,
}

#[derive(Deserialize)]
struct Enrolled {
    daemon_id: String,
    tenant: String,
    token: String,
}

#[derive(Deserialize)]
struct Rotated {
    daemon_id: String,
    token: String,
}

/// Enrolls or refreshes the token, connects once, and returns a line for the operator.
pub async fn enroll(options: Options) -> Result<String, EnrollError> {
    let state = &options.state_dir;
    let coordinator = &options.coordinator;
    let (daemon_id, token, verb) = match read_token(state)? {
        Some(stored) => {
            let (daemon_id, token) = rotate(coordinator, state, &stored).await?;
            (daemon_id, token, "Rotated the token of")
        }
        None => {
            let (daemon_id, token) = enroll_with_join_token(&options).await?;
            (daemon_id, token, "Enrolled")
        }
    };

    let mut socket = coordinator.connect(token.expose_secret()).await?;
    ping(&mut socket).await?;
    let _ = socket.close(None).await;
    Ok(format!(
        "{verb} daemon {daemon_id} and connected to {}.",
        coordinator.url()
    ))
}

/// The refusal of a token the coordinator no longer accepts, which happens
/// once the owner revokes the daemon.
pub fn revoked(state: &Path, how: &str) -> EnrollError {
    EnrollError::Refused(format!(
        "{how}, so the daemon was revoked. Remove {TOKEN_FILE} and {ENROLLMENT_FILE} from {} and enroll with a new join token",
        state.display(),
    ))
}

/// Asks the coordinator for a new token with `current` and stores it in
/// `state`. Returns the daemon id and the new token.
pub async fn rotate(
    coordinator: &Coordinator,
    state: &Path,
    current: &SecretString,
) -> Result<(String, SecretString), EnrollError> {
    let answer = coordinator
        .post(DAEMON_TOKEN_PATH, Some(current.expose_secret()), &json!({}))
        .await?;
    match answer.status {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => {
            return Err(revoked(state, "the coordinator refused the daemon token"));
        }
        status => {
            return Err(EnrollError::Unexpected {
                status,
                message: answer.message(),
            });
        }
    }
    let rotated: Rotated = serde_json::from_value(answer.body)
        .map_err(|error| ClientError::Body(error.to_string()))?;
    let token = SecretString::from(rotated.token);
    write_private(state, TOKEN_FILE, token.expose_secret().as_bytes())?;
    Ok((rotated.daemon_id, token))
}

/// Exchanges the join token for a daemon token and stores both the token and
/// the enrollment record. Returns the daemon id and the token.
pub async fn enroll_with_join_token(
    options: &Options,
) -> Result<(String, SecretString), EnrollError> {
    let state = &options.state_dir;
    let coordinator = &options.coordinator;
    let join = read_join_token(options)?;
    let answer = coordinator
        .post(
            ENROLL_PATH,
            None,
            &json!({"join_token": join.expose_secret(), "name": options.name}),
        )
        .await?;
    match answer.status {
        StatusCode::OK => {}
        StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
            return Err(EnrollError::Refused(format!(
                "the coordinator refused the enrollment: {}",
                answer.message()
            )));
        }
        status => {
            return Err(EnrollError::Unexpected {
                status,
                message: answer.message(),
            });
        }
    }
    let enrolled: Enrolled = serde_json::from_value(answer.body)
        .map_err(|error| ClientError::Body(error.to_string()))?;
    let record = Enrollment {
        coordinator: coordinator.url().to_string(),
        daemon_id: enrolled.daemon_id.clone(),
        tenant: enrolled.tenant,
    };
    let record =
        serde_json::to_vec_pretty(&record).map_err(|error| ClientError::Body(error.to_string()))?;
    // The token first, since a daemon that holds it can always rotate.
    let token = SecretString::from(enrolled.token);
    write_private(state, TOKEN_FILE, token.expose_secret().as_bytes())?;
    write_private(state, ENROLLMENT_FILE, &record)?;
    Ok((enrolled.daemon_id, token))
}

/// Sends a ping and waits for its pong.
async fn ping(socket: &mut Socket) -> Result<(), EnrollError> {
    socket
        .send(Message::Ping(PING.to_vec().into()))
        .await
        .map_err(|error| ClientError::WebSocket(Box::new(error)))?;
    let pong = async {
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Pong(payload)) if &payload[..] == PING => return true,
                Ok(Message::Close(_)) | Err(_) => return false,
                Ok(_) => {}
            }
        }
        false
    };
    match tokio::time::timeout(REQUEST_TIMEOUT, pong).await {
        Ok(true) => Ok(()),
        _ => Err(EnrollError::NoPong),
    }
}

/// The daemon token in the state directory, when the daemon has enrolled.
pub fn read_token(state: &Path) -> Result<Option<SecretString>, EnrollError> {
    let path = state.join(TOKEN_FILE);
    match fs::read_to_string(&path) {
        Ok(token) if !token.trim().is_empty() => {
            Ok(Some(SecretString::from(token.trim().to_owned())))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(EnrollError::State { path, source }),
    }
}

/// The join token from the systemd credential, or else from `--join-token-file`.
fn read_join_token(options: &Options) -> Result<SecretString, EnrollError> {
    let credential = options
        .credentials_dir
        .as_ref()
        .map(|dir| dir.join(JOIN_TOKEN_CREDENTIAL))
        .filter(|path| path.exists());
    let path = match (credential, &options.join_token_file) {
        (Some(path), _) => path,
        (None, Some(path)) => {
            if !path.is_absolute() || path.starts_with("/nix/store") {
                return Err(EnrollError::JoinTokenPath);
            }
            path.clone()
        }
        (None, None) => return Err(EnrollError::NoJoinToken),
    };
    let bytes = fs::read(&path).map_err(|source| EnrollError::ReadJoinToken {
        path: path.clone(),
        source,
    })?;
    match String::from_utf8(bytes) {
        Ok(text) if !text.trim().is_empty() => Ok(SecretString::from(text.trim().to_owned())),
        _ => Err(EnrollError::EmptyJoinToken { path }),
    }
}

/// Writes `contents` to `name` in `dir` with mode 0600, replacing the file
/// in one rename so a reader sees the old contents or the new ones.
fn write_private(dir: &Path, name: &str, contents: &[u8]) -> Result<(), EnrollError> {
    let state_error = |path: &Path| {
        let path = path.to_owned();
        move |source| EnrollError::State { path, source }
    };
    // Only directories this creates get mode 0700. The NixOS unit's
    // `StateDirectory` already exists with that mode.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(state_error(dir))?;
    let target = dir.join(name);
    let partial = dir.join(format!(".{name}.partial"));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)
        .map_err(state_error(&partial))?;
    // The mode applies only on creation, so a leftover file is narrowed too.
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(state_error(&partial))?;
    file.write_all(contents).map_err(state_error(&partial))?;
    file.sync_all().map_err(state_error(&partial))?;
    fs::rename(&partial, &target).map_err(state_error(&target))?;
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(state_error(dir))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "angelia-daemon-test-{}-{}",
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

    fn options(dir: &TempDir, file: Option<PathBuf>, credentials: Option<PathBuf>) -> Options {
        Options {
            coordinator: Coordinator::new(url::Url::parse("http://127.0.0.1:1").unwrap()).unwrap(),
            state_dir: dir.0.join("state"),
            join_token_file: file,
            credentials_dir: credentials,
            name: None,
        }
    }

    #[test]
    fn private_files_are_mode_0600_and_replaced_whole() {
        let dir = TempDir::new();
        write_private(&dir.0, TOKEN_FILE, b"agd_first").unwrap();
        write_private(&dir.0, TOKEN_FILE, b"agd_second").unwrap();
        let path = dir.0.join(TOKEN_FILE);
        assert_eq!(fs::read_to_string(&path).unwrap(), "agd_second");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            read_token(&dir.0).unwrap().unwrap().expose_secret(),
            "agd_second"
        );
        assert!(read_token(&dir.0.join("missing")).unwrap().is_none());
    }

    #[test]
    fn a_missing_state_directory_is_created_with_mode_0700() {
        let dir = TempDir::new();
        let state = dir.0.join("Application Support").join("angelia-daemon");
        write_private(&state, TOKEN_FILE, b"agd_first").unwrap();
        for created in [state.parent().unwrap(), state.as_path()] {
            let mode = fs::metadata(created).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", created.display());
        }
    }

    #[test]
    fn the_credential_wins_over_the_file() {
        let dir = TempDir::new();
        let file = dir.0.join("file");
        fs::write(&file, "agj_from_file\n").unwrap();
        let credentials = dir.0.join("credentials");
        fs::create_dir_all(&credentials).unwrap();

        let from_file = read_join_token(&options(
            &dir,
            Some(file.clone()),
            Some(credentials.clone()),
        ));
        assert_eq!(from_file.unwrap().expose_secret(), "agj_from_file");

        fs::write(
            credentials.join(JOIN_TOKEN_CREDENTIAL),
            "agj_from_credential",
        )
        .unwrap();
        let from_credential = read_join_token(&options(&dir, Some(file), Some(credentials)));
        assert_eq!(
            from_credential.unwrap().expose_secret(),
            "agj_from_credential"
        );
    }

    #[test]
    fn a_missing_empty_or_relative_join_token_is_an_error() {
        let dir = TempDir::new();
        assert!(matches!(
            read_join_token(&options(&dir, None, None)),
            Err(EnrollError::NoJoinToken)
        ));
        assert!(matches!(
            read_join_token(&options(&dir, Some(PathBuf::from("token")), None)),
            Err(EnrollError::JoinTokenPath)
        ));
        let empty = dir.0.join("empty");
        fs::write(&empty, "\n").unwrap();
        let error = read_join_token(&options(&dir, Some(empty), None)).unwrap_err();
        assert!(
            matches!(error, EnrollError::EmptyJoinToken { .. }),
            "{error}"
        );
    }
}
