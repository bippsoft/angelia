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
//!
//! The daemon runs every task on one runtime thread, so the writes and their
//! fsyncs run on a blocking thread through [`off_runtime`], and pings and
//! answers go on while the disk is slow.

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
use crate::secret::{self, SecretError, SecretSpec};

/// The file in the state directory holding the daemon token, mode 0600.
pub const TOKEN_FILE: &str = "daemon-token";

/// The file in the state directory describing the enrollment, mode 0600.
pub const ENROLLMENT_FILE: &str = "enrollment.json";

/// The join token, read under ADR 0012 from the systemd credential
/// `joinToken` or from `--join-token-file`.
pub const JOIN_TOKEN: SecretSpec = SecretSpec {
    what: "join token",
    credential: "joinToken",
    file_option: "--join-token-file",
};

const PING: &[u8] = b"angelia-daemon";

/// Why enrollment did not complete. None of the variants carries a token.
#[derive(Debug, thiserror::Error)]
pub enum EnrollError {
    #[error(transparent)]
    JoinToken(#[from] SecretError),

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

    #[error("{0}")]
    Config(String),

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
            EnrollError::JoinToken(_)
            | EnrollError::State { .. }
            | EnrollError::Refused(_)
            | EnrollError::Config(_) => false,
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
    /// The directory the agent binaries come from under ADR 0065.
    pub agent_dir: Option<PathBuf>,
    /// The keys that may sign a landing under ADR 0076.
    pub signers_file: Option<PathBuf>,
    /// The file of the GitHub token of ADR 0052.
    pub github_token_file: Option<PathBuf>,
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
    // The caller gets the token only once it is stored.
    let state = state.to_owned();
    let token = off_runtime(move || {
        write_private(&state, TOKEN_FILE, token.expose_secret().as_bytes())?;
        Ok(token)
    })
    .await?;
    Ok((rotated.daemon_id, token))
}

/// Exchanges the join token for a daemon token and stores both the token and
/// the enrollment record. Returns the daemon id and the token.
pub async fn enroll_with_join_token(
    options: &Options,
) -> Result<(String, SecretString), EnrollError> {
    let state = &options.state_dir;
    let coordinator = &options.coordinator;
    let join = secret::read(
        JOIN_TOKEN,
        options.credentials_dir.as_deref(),
        options.join_token_file.as_deref(),
    )?;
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
    let token = SecretString::from(enrolled.token);
    let state = state.to_owned();
    let token = off_runtime(move || {
        // The token first, since a daemon that holds it can always rotate.
        write_private(&state, TOKEN_FILE, token.expose_secret().as_bytes())?;
        write_private(&state, ENROLLMENT_FILE, &record)?;
        Ok(token)
    })
    .await?;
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

/// Runs `write`, which blocks on the disk, on a blocking thread and waits
/// for it. The write goes on to the end even when the caller stops waiting.
pub async fn off_runtime<T: Send + 'static>(
    write: impl FnOnce() -> Result<T, EnrollError> + Send + 'static,
) -> Result<T, EnrollError> {
    match tokio::task::spawn_blocking(write).await {
        Ok(written) => written,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        // Only a runtime that is shutting down cancels a blocking task.
        Err(error) => Err(EnrollError::State {
            path: PathBuf::new(),
            source: io::Error::other(error.to_string()),
        }),
    }
}

/// Runs [`write_private`] through [`off_runtime`].
pub async fn store(dir: &Path, name: &str, contents: Vec<u8>) -> Result<(), EnrollError> {
    let (dir, name) = (dir.to_owned(), name.to_owned());
    off_runtime(move || write_private(&dir, &name, &contents)).await
}

/// Writes `contents` to `name` in `dir` with mode 0600, replacing the file
/// in one rename so a reader sees the old contents or the new ones. It
/// blocks on two fsyncs, so the daemon calls it through [`off_runtime`].
pub fn write_private(dir: &Path, name: &str, contents: &[u8]) -> Result<(), EnrollError> {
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
    #[cfg(test)]
    hold::wait(dir, contents);
    file.sync_all().map_err(state_error(&partial))?;
    fs::rename(&partial, &target).map_err(state_error(&target))?;
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(state_error(dir))?;
    Ok(())
}

/// Lets a test hold a write before its fsync, as a slow disk would, until
/// the test releases it.
#[cfg(test)]
pub(crate) mod hold {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// How long a held write waits for its release before it goes on.
    const LIMIT: Duration = Duration::from_secs(10);

    /// A hold no write has reached yet.
    struct Armed {
        dir: PathBuf,
        contents: Vec<u8>,
        hold: Arc<Hold>,
    }

    static ARMED: Mutex<Vec<Armed>> = Mutex::new(Vec::new());

    #[derive(Default)]
    struct State {
        holding: bool,
        released: bool,
    }

    /// One write held in a blocking thread.
    #[derive(Default)]
    pub struct Hold {
        state: Mutex<State>,
        changed: Condvar,
    }

    impl Hold {
        /// Holds the next write of `contents` to a file in `dir`.
        pub fn arm(dir: &Path, contents: &[u8]) -> Arc<Hold> {
            let hold = Arc::new(Hold::default());
            ARMED.lock().unwrap().push(Armed {
                dir: dir.to_owned(),
                contents: contents.to_owned(),
                hold: Arc::clone(&hold),
            });
            hold
        }

        /// Whether the write waits in the hold now.
        pub fn is_holding(&self) -> bool {
            self.state.lock().unwrap().holding
        }

        /// Lets the held write go on.
        pub fn release(&self) {
            self.state.lock().unwrap().released = true;
            self.changed.notify_all();
        }
    }

    /// Waits while a hold armed for this write is not released.
    pub(super) fn wait(dir: &Path, contents: &[u8]) {
        let hold = {
            let mut armed = ARMED.lock().unwrap();
            let Some(index) = armed
                .iter()
                .position(|armed| armed.dir == dir && armed.contents == contents)
            else {
                return;
            };
            armed.remove(index).hold
        };
        let mut state = hold.state.lock().unwrap();
        state.holding = true;
        let (mut state, _) = hold
            .changed
            .wait_timeout_while(state, LIMIT, |state| !state.released)
            .unwrap();
        state.holding = false;
    }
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
}
