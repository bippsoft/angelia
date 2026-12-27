//! Task environments from an approved `.envrc`, under ADR 0018 and
//! ADR 0061.
//!
//! An `.envrc` runs arbitrary shell, so the daemon runs one only when the
//! SHA-256 of its content is approved for the repository of the workspace.
//! An `.envrc` with any other content, including one an agent edited, is
//! refused with an [`EnvrcApprovalRequest`] and runs only once the user
//! approves that content.
//!
//! direnv keeps its own allow list, keyed by path and content, and a task
//! workspace is a new path each time. For an approved `.envrc` the daemon
//! therefore runs `direnv allow` on it, checks that the file still has the
//! approved hash, and runs `direnv export json` in the workspace. direnv in
//! turn loads the file only while its content is one it allowed for that
//! path, so a change after the check is refused by direnv. The allow goes
//! into the direnv state of the daemon's user, so that user's own shell in
//! the same worktree loads the same environment.
//!
//! The approvals live in `envrc-approvals.json` in the state directory,
//! mode 0600, and are written whole on every change.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use angelia_protocol::environment::{EnvironmentSource, EnvrcApprovalRequest};
use angelia_protocol::repository::RepositoryId;
use angelia_protocol::workspace::Workspace;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{DIRENV_STATE, EnvironmentError, ResolvedEnvironment};
use crate::enroll::{self, EnrollError};
use crate::repository::{self, Tools};

/// The file in the state directory holding the approvals.
pub const FILE: &str = "envrc-approvals.json";

/// The name of the file at the root of a workspace.
pub const NAME: &str = ".envrc";

/// The largest `.envrc` the daemon reads, so its content fits an approval
/// request.
pub const MAX_BYTES: usize = 64 * 1024;

/// How long `direnv export json` may run. An `.envrc` with `use flake` can
/// build a whole devShell on its first load.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long `direnv allow` and `direnv deny` may run.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(30);

/// The approved hashes of one repository.
#[derive(Clone, Serialize, Deserialize)]
struct Approved {
    repository: RepositoryId,
    sha256: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    repositories: Vec<Approved>,
}

/// The `.envrc` of a workspace as the daemon read it.
struct Envrc {
    path: String,
    sha256: String,
    content: String,
}

/// The approved `.envrc` hashes of every repository on this daemon and the
/// file that keeps them.
pub struct Approvals {
    state: PathBuf,
    approved: Mutex<Vec<Approved>>,
    /// Held across each write of the file, so one approval cannot replace
    /// another's.
    writing: tokio::sync::Mutex<()>,
}

impl Approvals {
    /// Reads the approvals from the state directory. A missing file holds
    /// none.
    pub fn load(state: &Path) -> Result<Self, EnrollError> {
        let stored: Stored = repository::read_state(state, FILE)?;
        Ok(Self {
            state: state.to_owned(),
            approved: Mutex::new(stored.repositories),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    /// Whether `sha256` is approved for `repository`.
    pub fn is_approved(&self, repository: &RepositoryId, sha256: &str) -> bool {
        self.lock().iter().any(|known| {
            known.repository == *repository && known.sha256.iter().any(|hash| hash == sha256)
        })
    }

    /// Approves the `.envrc` of `workspace` for its repository, when the
    /// file still has the hash `sha256` the user was shown.
    pub async fn approve(
        &self,
        workspace: &Workspace,
        sha256: &str,
    ) -> Result<(), EnvironmentError> {
        let envrc = read(workspace)?.ok_or_else(|| {
            EnvironmentError::Refused(format!("the workspace at {} has no {NAME}", workspace.path))
        })?;
        if envrc.sha256 != sha256 {
            return Err(EnvironmentError::Refused(format!(
                "the {NAME} at {} has the SHA-256 {}, not {sha256}, so read it again before approving it",
                envrc.path, envrc.sha256
            )));
        }
        let _writing = self.writing.lock().await;
        let mut updated = self.lock().clone();
        match updated
            .iter_mut()
            .find(|known| known.repository == workspace.repository)
        {
            Some(known) if known.sha256.contains(&envrc.sha256) => return Ok(()),
            Some(known) => known.sha256.push(envrc.sha256),
            None => updated.push(Approved {
                repository: workspace.repository.clone(),
                sha256: vec![envrc.sha256],
            }),
        }
        let text = serde_json::to_vec_pretty(&Stored {
            repositories: updated.clone(),
        })
        .expect("the approvals serialize");
        enroll::store(&self.state, FILE, text).await?;
        *self.lock() = updated;
        Ok(())
    }

    /// The environment the `.envrc` of `workspace` loads, or `None` when the
    /// workspace has no `.envrc`. An `.envrc` without an approval is refused
    /// with the request a client shows, and is not run.
    pub async fn resolve(
        &self,
        tools: &Tools,
        workspace: &Workspace,
    ) -> Result<Option<ResolvedEnvironment>, EnvironmentError> {
        let Some(envrc) = read(workspace)? else {
            return Ok(None);
        };
        if !self.is_approved(&workspace.repository, &envrc.sha256) {
            return Err(EnvironmentError::Unapproved(Box::new(
                EnvrcApprovalRequest {
                    task: workspace.task.clone(),
                    repository: workspace.repository.clone(),
                    path: envrc.path,
                    sha256: envrc.sha256,
                    content: envrc.content,
                },
            )));
        }
        let dir = Path::new(&workspace.path);
        let file = envrc.path.as_str();
        direnv(tools, dir, &["allow", file], ALLOW_TIMEOUT).await?;
        // `direnv allow` read the file again. Content written in between is
        // what direnv now allows, so it is taken back unless it is the
        // approved content.
        let now = read(workspace)?;
        if now.as_ref().map(|now| &now.sha256) != Some(&envrc.sha256) {
            let _ = direnv(tools, dir, &["deny", file], ALLOW_TIMEOUT).await;
            return Err(EnvironmentError::Refused(format!(
                "the {NAME} at {file} changed while the daemon allowed it, so resolve the environment again"
            )));
        }
        let output = direnv(tools, dir, &["export", "json"], EXPORT_TIMEOUT).await?;
        let environment = parse_export(&output)?;
        // direnv loads the nearest `.envrc` it finds, which has to be the
        // one whose hash was checked.
        match environment.set.get("DIRENV_FILE") {
            Some(loaded) if loaded == file => Ok(Some(environment)),
            loaded => Err(EnvironmentError::Refused(format!(
                "direnv loaded {} instead of {file}",
                loaded.map_or("nothing", String::as_str)
            ))),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Approved>> {
        // A panic while holding the lock leaves the list as it was.
        self.approved
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The SHA-256 of `bytes` as 64 lowercase hexadecimal digits.
pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Reads the `.envrc` at the root of `workspace`, or `None` when there is
/// none.
fn read(workspace: &Workspace) -> Result<Option<Envrc>, EnvironmentError> {
    // The workspace path is UTF-8, so the joined path is too.
    let path = Path::new(&workspace.path)
        .join(NAME)
        .to_string_lossy()
        .into_owned();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(EnvironmentError::Refused(format!(
                "cannot read {path}: {error}"
            )));
        }
    };
    if bytes.len() > MAX_BYTES {
        return Err(EnvironmentError::Refused(format!(
            "{path} has {} bytes, more than the {MAX_BYTES} the daemon reads",
            bytes.len()
        )));
    }
    let sha256 = sha256(&bytes);
    // The user approves the text the request shows, so that text has to be
    // the whole file.
    let content = String::from_utf8(bytes)
        .map_err(|_| EnvironmentError::Refused(format!("{path} is not UTF-8")))?;
    Ok(Some(Envrc {
        path,
        sha256,
        content,
    }))
}

/// Reads the output of `direnv export json`, an object whose members are
/// the variables to set and, with `null`, the ones to remove. direnv prints
/// nothing when the environment does not change.
fn parse_export(output: &str) -> Result<ResolvedEnvironment, EnvironmentError> {
    let changes: BTreeMap<String, Option<String>> = if output.trim().is_empty() {
        BTreeMap::new()
    } else {
        serde_json::from_str(output).map_err(|error| {
            EnvironmentError::Refused(format!(
                "`direnv export json` printed unexpected output: {error}"
            ))
        })?
    };
    let mut set = BTreeMap::new();
    let mut unset = BTreeSet::new();
    for (name, value) in changes {
        match value {
            Some(value) => {
                set.insert(name, value);
            }
            None => {
                unset.insert(name);
            }
        }
    }
    Ok(ResolvedEnvironment {
        source: EnvironmentSource::Envrc,
        set,
        unset,
    })
}

/// Runs `direnv` with `args` in `dir` and returns its standard output.
async fn direnv(
    tools: &Tools,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, EnvironmentError> {
    let mut command = tokio::process::Command::new(&tools.direnv);
    command
        .args(args)
        .current_dir(dir)
        // The daemon's own `PWD` names another directory.
        .env("PWD", dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for name in DIRENV_STATE {
        command.env_remove(name);
    }
    if let Some(home) = &tools.home {
        // direnv keeps its allow list below the data directory.
        command
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_STATE_HOME", home.join(".local/state"));
    }
    let failed = |message: String| {
        EnvironmentError::Refused(format!("`direnv {}` failed: {message}", args.join(" ")))
    };
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| failed(format!("no answer in {} s", timeout.as_secs())))?
        .map_err(|error| match error.kind() {
            // The program itself is missing, not a file it was given.
            std::io::ErrorKind::NotFound => failed(format!(
                "the daemon cannot find `{}` to run, so put direnv on its PATH",
                tools.direnv.display()
            )),
            _ => failed(error.to_string()),
        })?;
    if !output.status.success() {
        return Err(failed(plain(&String::from_utf8_lossy(&output.stderr))));
    }
    String::from_utf8(output.stdout).map_err(|_| failed("the output is not UTF-8".to_owned()))
}

/// `text` without the terminal color sequences direnv writes to standard
/// error even when it is not a terminal.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A sequence ends at its first letter, as `ESC [ 3 1 m` does.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain.trim().to_owned()
}

#[cfg(test)]
mod tests;
