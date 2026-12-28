//! The repositories registered on this daemon, under ADR 0017 and ADR 0055.
//!
//! A path registers when its root holds a jj repository colocated with git
//! or a git working tree. `.jj` at the root makes it a jj repository, which
//! is colocated when `git` run at the root finds the same git directory
//! that `jj git root` names. A jj repository that is not colocated is
//! refused with the command that enables colocation. Each registration
//! first checks that `git` is 2.42 or later, and for jj that `jj` is 0.47 or
//! later, since `jj workspace add --colocate` needs both.
//!
//! The registry lives in `repositories.json` in the state directory, mode
//! 0600, and is written whole on every change.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use angelia_protocol::repository::{Repository, RepositoryId, RepositoryRefusedData, Vcs};
use angelia_protocol::{ErrorObject, error_code};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::enroll::{self, EnrollError};

/// The file in the state directory holding the registry.
pub const FILE: &str = "repositories.json";

/// The oldest `jj` and `git` the daemon accepts, as ADR 0017 pins them.
pub const JJ_FLOOR: (u64, u64) = (0, 47);
pub const GIT_FLOOR: (u64, u64) = (2, 42);

/// How long one `jj` or `git` command may run.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a path did not register.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("the path `{0}` is not absolute")]
    Relative(String),

    #[error(
        "`{0}` is not a devShell name, which starts with a letter or `_` and holds only ASCII letters, digits, `_`, `-` and `'`"
    )]
    Shell(String),

    #[error(
        "`{0}` is not a nixpkgs attribute path, which joins one or more names by `.`, each holding only ASCII letters, digits, `_`, `-`, `+` and `'`"
    )]
    Package(String),

    #[error("cannot open {}: {source}", path.display())]
    Unreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{} holds no jj repository or git working tree at its root", .0.display())]
    NotARepository(PathBuf),

    #[error("{} is inside the repository at {}, so register that root instead", path.display(), root.display())]
    NotRoot { path: PathBuf, root: PathBuf },

    #[error("the jj repository at {} is not colocated with git, so run `{command}` and register it again", path.display())]
    NotColocated { path: PathBuf, command: String },

    #[error("{tool} {found} is older than {}.{}, the oldest this daemon accepts", floor.0, floor.1)]
    Outdated {
        tool: &'static str,
        found: String,
        floor: (u64, u64),
    },

    #[error("`{tool}` failed: {message}")]
    Tool { tool: &'static str, message: String },

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl RegisterError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            RegisterError::Relative(_) | RegisterError::Shell(_) | RegisterError::Package(_) => {
                error_code::INVALID_PARAMS
            }
            RegisterError::State(_) => error_code::INTERNAL_ERROR,
            _ => error_code::REPOSITORY_REFUSED,
        };
        let mut error = ErrorObject::new(code, self.to_string());
        if let RegisterError::NotColocated { command, .. } = self {
            let data = RepositoryRefusedData {
                command: Some(command.clone()),
            };
            error.data = serde_json::to_value(data).ok();
        }
        error
    }
}

/// The `jj`, `git`, `direnv`, `gpg` and `gpgv` programs the daemon runs,
/// found on `PATH` unless a test names others. A test also names the home directory they
/// run in, since `jj` keeps the configuration of a workspace below it and
/// `direnv` its allow list.
#[derive(Debug, Clone)]
pub struct Tools {
    pub jj: PathBuf,
    pub git: PathBuf,
    pub direnv: PathBuf,
    /// `gpg` dearmors the keys that may sign a landing, and `gpgv` verifies
    /// a landing's signature against them, under ADR 0076.
    pub gpg: PathBuf,
    pub gpgv: PathBuf,
    pub home: Option<PathBuf>,
    /// The directory holding `claude` and `codex` under ADR 0065, which the
    /// modules set to the `bin` of the tools package. Without it the daemon
    /// starts no agent.
    pub agents: Option<PathBuf>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            jj: PathBuf::from("jj"),
            git: PathBuf::from("git"),
            direnv: PathBuf::from("direnv"),
            gpg: PathBuf::from("gpg"),
            gpgv: PathBuf::from("gpgv"),
            home: None,
            agents: None,
        }
    }
}

impl Tools {
    async fn run(&self, tool: &'static str, args: &[&str]) -> Result<String, RegisterError> {
        self.run_for(tool, args, COMMAND_TIMEOUT).await
    }

    /// Runs `tool` with `args` and returns its trimmed standard output, or
    /// fails when it exits with an error or runs longer than `timeout`.
    pub(crate) async fn run_for(
        &self,
        tool: &'static str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<String, RegisterError> {
        let stdout = self.output_for(tool, args, &[], timeout).await?;
        String::from_utf8(stdout)
            .map(|stdout| stdout.trim().to_owned())
            .map_err(|_| RegisterError::Tool {
                tool,
                message: "the output is not UTF-8".to_owned(),
            })
    }

    /// Runs `tool` with `args` and the variables `env`, and returns its
    /// standard output as it is, or fails as [`Tools::run_for`] does.
    pub(crate) async fn output_for(
        &self,
        tool: &'static str,
        args: &[&str],
        env: &[(&str, &Path)],
        timeout: Duration,
    ) -> Result<Vec<u8>, RegisterError> {
        let program = match tool {
            "jj" => &self.jj,
            "gpg" => &self.gpg,
            "gpgv" => &self.gpgv,
            _ => &self.git,
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            // The daemon's own environment must not point git elsewhere.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        if let Some(home) = &self.home {
            command
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home.join(".config"));
        }
        command.envs(env.iter().copied());
        let failed = |message: String| RegisterError::Tool { tool, message };
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| failed(format!("no answer in {} s", timeout.as_secs())))?
            .map_err(|error| failed(error.to_string()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(failed(stderr.trim().to_owned()));
        }
        Ok(output.stdout)
    }

    /// Fails unless `tool --version` reports `floor` or later.
    async fn check_version(
        &self,
        tool: &'static str,
        floor: (u64, u64),
    ) -> Result<(), RegisterError> {
        let output = self.run(tool, &["--version"]).await?;
        let found = output
            .split_whitespace()
            .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
            .unwrap_or(&output);
        match parse_version(found) {
            Some(version) if version >= floor => Ok(()),
            _ => Err(RegisterError::Outdated {
                tool,
                found: found.to_owned(),
                floor,
            }),
        }
    }

    /// The working tree root and the common git directory `git` finds from
    /// `dir`, both with symbolic links resolved.
    async fn git_dirs(&self, dir: &Path) -> Result<(PathBuf, PathBuf), RegisterError> {
        let dir = utf8(dir)?;
        let output = self
            .run(
                "git",
                &[
                    "-C",
                    dir,
                    "rev-parse",
                    "--path-format=absolute",
                    "--show-toplevel",
                    "--git-common-dir",
                ],
            )
            .await?;
        let mut lines = output.lines().map(canonical);
        match (lines.next(), lines.next()) {
            (Some(top), Some(common)) => Ok((top?, common?)),
            _ => Err(RegisterError::Tool {
                tool: "git",
                message: format!("unexpected output `{output}`"),
            }),
        }
    }

    /// Finds the root and version control of the repository at `path`.
    pub async fn detect(&self, path: &str) -> Result<(PathBuf, Vcs), RegisterError> {
        if !Path::new(path).is_absolute() {
            return Err(RegisterError::Relative(path.to_owned()));
        }
        let root = canonical(path)?;
        if !root.is_dir() {
            return Err(RegisterError::NotARepository(root));
        }
        self.check_version("git", GIT_FLOOR).await?;
        let has_git = root.join(".git").exists();

        if root.join(".jj").is_dir() {
            self.check_version("jj", JJ_FLOOR).await?;
            let jj_git = self
                .run(
                    "jj",
                    &[
                        "--color=never",
                        "--no-pager",
                        "--ignore-working-copy",
                        "-R",
                        utf8(&root)?,
                        "git",
                        "root",
                    ],
                )
                .await
                .and_then(canonical)?;
            let colocated = match self.git_dirs(&root).await {
                Ok((top, common)) => top == root && common == jj_git,
                Err(error) if has_git => return Err(error),
                Err(_) => false,
            };
            if !colocated {
                let command = format!("jj -R {} git colocation enable", shell_quote(utf8(&root)?));
                return Err(RegisterError::NotColocated {
                    path: root,
                    command,
                });
            }
            return Ok((root, Vcs::Jj));
        }

        match self.git_dirs(&root).await {
            Ok((top, _)) if top == root => Ok((root, Vcs::Git)),
            Ok((top, _)) => Err(RegisterError::NotRoot {
                path: root,
                root: top,
            }),
            Err(error) if has_git => Err(error),
            Err(_) => Err(RegisterError::NotARepository(root)),
        }
    }
}

/// Fails unless `shell` is an attribute name Nix accepts without quotes, so
/// it can stand in a flake output path as it is.
fn check_shell(shell: &str) -> Result<(), RegisterError> {
    let fits = shell.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && shell
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-'".contains(c));
    if fits {
        Ok(())
    } else {
        Err(RegisterError::Shell(shell.to_owned()))
    }
}

/// Fails unless `package` is a nixpkgs attribute path whose names can each
/// stand in a quoted Nix attribute name without an escape.
fn check_package(package: &str) -> Result<(), RegisterError> {
    let fits = package.split('.').all(|name| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-+'".contains(c))
    });
    if fits {
        Ok(())
    } else {
        Err(RegisterError::Package(package.to_owned()))
    }
}

/// `major.minor` from a version such as `0.48.0` or `2.39.5`.
fn parse_version(version: &str) -> Option<(u64, u64)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((major, minor.parse().ok()?))
}

pub(crate) fn canonical(path: impl AsRef<Path>) -> Result<PathBuf, RegisterError> {
    let path = path.as_ref();
    std::fs::canonicalize(path).map_err(|source| RegisterError::Unreadable {
        path: path.to_owned(),
        source,
    })
}

pub(crate) fn utf8(path: &Path) -> Result<&str, RegisterError> {
    path.to_str().ok_or_else(|| RegisterError::Tool {
        tool: "angelia-daemon",
        message: format!("the path {} is not UTF-8", path.display()),
    })
}

/// `text` as one word for a POSIX shell.
fn shell_quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    repositories: Vec<Repository>,
}

/// The repositories of this daemon and the file that keeps them.
pub struct Registry {
    state: PathBuf,
    tools: Tools,
    repositories: Mutex<Vec<Repository>>,
    /// Held across each write of the file, so one registration cannot
    /// replace another's.
    writing: tokio::sync::Mutex<()>,
}

/// Reads the JSON file `name` in the state directory, and a missing file as
/// the default value.
pub(crate) fn read_state<T: Default + DeserializeOwned>(
    state: &Path,
    name: &str,
) -> Result<T, EnrollError> {
    let path = state.join(name);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| EnrollError::State {
            path,
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(source) => Err(EnrollError::State { path, source }),
    }
}

impl Registry {
    /// Reads the registry from the state directory. A missing file is an
    /// empty registry.
    pub fn load(state: &Path, tools: Tools) -> Result<Self, EnrollError> {
        let stored: Stored = read_state(state, FILE)?;
        Ok(Self {
            state: state.to_owned(),
            tools,
            repositories: Mutex::new(stored.repositories),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    pub fn list(&self) -> Vec<Repository> {
        self.lock().clone()
    }

    /// The registered repository with the id `id`.
    pub fn get(&self, id: &RepositoryId) -> Option<Repository> {
        self.lock().iter().find(|known| known.id == *id).cloned()
    }

    pub fn tools(&self) -> &Tools {
        &self.tools
    }

    /// Registers the repository at `path` with the devShell `shell` of its
    /// flake and no `packages` for the fallback.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "tests register without packages")
    )]
    pub async fn register(
        &self,
        path: &str,
        shell: Option<&str>,
    ) -> Result<Repository, RegisterError> {
        self.register_with(path, shell, &[]).await
    }

    /// Registers the repository at `path` with the devShell `shell` of its
    /// flake and the nixpkgs `packages` of its generated fallback flake. A
    /// path registered before keeps its id and takes the version control
    /// detected now and the `shell` and `packages` given now.
    pub async fn register_with(
        &self,
        path: &str,
        shell: Option<&str>,
        packages: &[String],
    ) -> Result<Repository, RegisterError> {
        if let Some(shell) = shell {
            check_shell(shell)?;
        }
        for package in packages {
            check_package(package)?;
        }
        let shell = shell.map(str::to_owned);
        let packages = packages.to_vec();
        let (root, vcs) = self.tools.detect(path).await?;
        let path = utf8(&root)?.to_owned();
        let _writing = self.writing.lock().await;
        let mut updated = self.lock().clone();
        let repository = match updated.iter_mut().find(|known| known.path == path) {
            Some(known) => {
                known.vcs = vcs;
                known.shell = shell;
                known.packages = packages;
                known.clone()
            }
            None => {
                let repository = Repository {
                    id: format!("re-{}", uuid::Uuid::now_v7()).into(),
                    path,
                    vcs,
                    shell,
                    packages,
                };
                updated.push(repository.clone());
                repository
            }
        };
        let text = serde_json::to_vec_pretty(&Stored {
            repositories: updated.clone(),
        })
        .expect("the registry serializes");
        enroll::store(&self.state, FILE, text).await?;
        *self.lock() = updated;
        Ok(repository)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Repository>> {
        // A panic while holding the lock leaves the list as it was.
        self.repositories
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
pub(crate) mod tests;
