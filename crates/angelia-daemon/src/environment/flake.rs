//! The flake devShell of a task environment, the second source of ADR 0018,
//! under ADR 0062.
//!
//! A workspace without `flake.nix` does not use this source. Otherwise the
//! daemon builds `devShells.<system>.<name>` of the flake with
//! `nix print-dev-env --json`, where the name is the repository's `shell` or
//! `default`. It never writes `flake.lock` into the workspace. A build
//! reports its last lines through a callback at most once a second, then
//! once more when it is ready or has failed, and a failed build is an
//! [`EnvironmentError::Build`] that carries the same status.
//!
//! A workspace whose `flake.lock` git tracks is cached under a key that
//! covers the system, the flake output, `flake.lock` and every `.nix` file
//! git tracks, each by the SHA-256 of its content on disk. The entry lives
//! in `environments/<key>.json` in the state directory, mode 0600, and the
//! build passes `--profile environments/<key>`, so the shell stays a garbage
//! collector root. A cache hit reads the entry and runs no `nix` at all.
//! One lock per key keeps two tasks from building the same shell at once.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use angelia_protocol::environment::{
    EnvironmentSource, EnvironmentState, EnvironmentStatus, FlakeShell,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

use super::{EnvironmentError, ResolvedEnvironment};
use crate::enroll::{self, EnrollError};
use crate::repository::{RegisterError, Tools};

/// The directory in the state directory holding the cache.
pub const DIR: &str = "environments";

/// The devShell a repository without a `shell` uses.
pub const DEFAULT_SHELL: &str = "default";

/// How many lines of the build an environment carries.
const LOG_LINES: usize = 40;

/// How long one build may run.
const BUILD_TIMEOUT: Duration = Duration::from_secs(3600);

/// How often a build reports its progress at most.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);

/// How long `git` may take to list the files of the key.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Exported variables that describe the sandbox `nix print-dev-env` ran
/// the shell in rather than the shell itself.
const SANDBOX: &[&str] = &[
    "HOME",
    "NIX_BUILD_TOP",
    "NIX_LOG_FD",
    "TEMP",
    "TEMPDIR",
    "TERM",
    "TMP",
    "TMPDIR",
];

/// The `PATH` a devShell exports when no input adds to it.
const NO_PATH: &str = "/path-not-set";

/// A cache entry.
#[derive(Serialize, Deserialize)]
struct Cached {
    shell: String,
    build_ms: u64,
    variables: BTreeMap<String, String>,
}

/// One variable of `nix print-dev-env --json`.
#[derive(Deserialize)]
struct Variable {
    #[serde(rename = "type")]
    kind: String,
    value: serde_json::Value,
}

#[derive(Deserialize)]
struct DevEnv {
    variables: BTreeMap<String, Variable>,
}

/// One devShell to take from the cache or build.
pub(super) struct Shell<'a> {
    pub task: &'a TaskId,
    pub source: EnvironmentSource,
    /// The flake reference before `#`, such as the workspace path or
    /// `path:<dir>`.
    pub flake: &'a str,
    /// The flake output, such as `devShells.x86_64-linux.default`.
    pub output: &'a str,
    /// The cache key, or `None` to build without caching.
    pub key: Option<&'a str>,
}

/// The variables of a devShell and how the daemon came by them.
pub(super) struct Built {
    pub variables: BTreeMap<String, String>,
    pub cache_hit: bool,
    /// How long the build took, or the one that filled the cache.
    pub build_ms: u64,
}

/// The devShells of this daemon and the cache that keeps them.
pub struct DevShells {
    state: PathBuf,
    nix: PathBuf,
    building: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl DevShells {
    /// Builds with `nix` on `PATH` unless a test names another program.
    pub fn new(state: &Path, nix: PathBuf) -> Self {
        Self {
            state: state.to_owned(),
            nix,
            building: Mutex::new(HashMap::new()),
        }
    }

    /// Resolves the devShell `shell` of the flake in `workspace`, or
    /// `default` without one, and answers `None` when the workspace holds
    /// no `flake.nix`. `status` receives the status while the shell builds.
    pub async fn resolve(
        &self,
        tools: &Tools,
        workspace: &Workspace,
        shell: Option<&str>,
        rebuild: bool,
        status: &(dyn Fn(&EnvironmentStatus) + Sync),
    ) -> Result<Option<(ResolvedEnvironment, FlakeShell)>, EnvironmentError> {
        let root = Path::new(&workspace.path);
        if !root.join("flake.nix").is_file() {
            return Ok(None);
        }
        let output = format!("devShells.{}.{}", system(), shell.unwrap_or(DEFAULT_SHELL));
        let lock = read_optional(&root.join("flake.lock"))?;
        let base_lock = tools
            .run_for(
                "git",
                &[
                    "-C",
                    &workspace.path,
                    "show",
                    &format!("{}:flake.lock", workspace.base),
                ],
                GIT_TIMEOUT,
            )
            .await
            .ok();
        let lock_drift = match (&lock, &base_lock) {
            (Some(lock), Some(base)) => String::from_utf8_lossy(lock).trim() != base,
            (None, None) => false,
            _ => true,
        };
        let mut flake = FlakeShell {
            shell: output.clone(),
            lock: lock.as_deref().map(hex_sha256),
            lock_drift,
            cache_hit: false,
            build_ms: 0,
        };
        let key = match lock {
            Some(_) => key(tools, root, &output).await.map_err(refused)?,
            None => None,
        };
        let shell = Shell {
            task: &workspace.task,
            source: EnvironmentSource::Flake,
            flake: &workspace.path,
            output: &output,
            key: key.as_deref(),
        };
        let built = self.shell(&shell, rebuild, None, status).await?;
        flake.cache_hit = built.cache_hit;
        flake.build_ms = built.build_ms;
        Ok(Some((
            resolved(EnvironmentSource::Flake, built.variables),
            flake,
        )))
    }

    /// Takes `shell` from the cache, or builds it after writing `prepare`,
    /// a file named by its directory, name and contents, and caches it when
    /// it has a key. `rebuild` skips the cache.
    pub(super) async fn shell(
        &self,
        shell: &Shell<'_>,
        rebuild: bool,
        prepare: Option<(&Path, &str, &[u8])>,
        status: &(dyn Fn(&EnvironmentStatus) + Sync),
    ) -> Result<Built, EnvironmentError> {
        let Some(key) = shell.key else {
            write(prepare).await?;
            let (variables, build_ms) = self.build(shell, status).await?;
            return Ok(Built {
                variables,
                cache_hit: false,
                build_ms,
            });
        };
        let building = self
            .building
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(key.to_owned())
            .or_default()
            .clone();
        let _building = building.lock().await;
        let entry = self.state.join(DIR).join(format!("{key}.json"));
        if !rebuild
            && self.state.join(DIR).join(key).exists()
            && let Some(cached) = read_optional(&entry)?
            && let Ok(cached) = serde_json::from_slice::<Cached>(&cached)
        {
            return Ok(Built {
                variables: cached.variables,
                cache_hit: true,
                build_ms: cached.build_ms,
            });
        }
        write(prepare).await?;
        let (variables, build_ms) = self.build(shell, status).await?;
        let cached = Cached {
            shell: shell.output.to_owned(),
            build_ms,
            variables,
        };
        let text = serde_json::to_vec_pretty(&cached).expect("the cache entry serializes");
        enroll::store(&self.state.join(DIR), &format!("{key}.json"), text).await?;
        Ok(Built {
            variables: cached.variables,
            cache_hit: false,
            build_ms,
        })
    }

    /// Runs `nix print-dev-env` and returns the shell's variables and how
    /// long the build took in milliseconds.
    async fn build(
        &self,
        shell: &Shell<'_>,
        status: &(dyn Fn(&EnvironmentStatus) + Sync),
    ) -> Result<(BTreeMap<String, String>, u64), EnvironmentError> {
        let mut command = tokio::process::Command::new(&self.nix);
        command
            .args([
                "--extra-experimental-features",
                "nix-command flakes",
                "print-dev-env",
                "--json",
                "--no-write-lock-file",
                "--print-build-logs",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        if let Some(key) = shell.key {
            let dir = self.state.join(DIR);
            std::fs::DirBuilder::new()
                .recursive(true)
                .create(&dir)
                .map_err(|source| EnrollError::State {
                    path: dir.clone(),
                    source,
                })?;
            command.arg("--profile").arg(dir.join(key));
        }
        command.arg(format!("{}#{}", shell.flake, shell.output));

        let mut environment = EnvironmentStatus {
            task: shell.task.clone(),
            source: shell.source,
            state: EnvironmentState::Building,
            shell: shell.output.to_owned(),
            log: Vec::new(),
            error: None,
        };
        status(&environment);
        let started = Instant::now();
        let outcome =
            tokio::time::timeout(BUILD_TIMEOUT, run(command, &mut environment, status)).await;
        let failure = match outcome {
            Err(_) => format!(
                "`nix print-dev-env` ran longer than {} min",
                BUILD_TIMEOUT.as_secs() / 60
            ),
            Ok(Err(error)) => error,
            Ok(Ok(stdout)) => match variables(&stdout) {
                Ok(variables) => {
                    environment.state = EnvironmentState::Ready;
                    status(&environment);
                    return Ok((variables, started.elapsed().as_millis() as u64));
                }
                Err(error) => format!("`nix print-dev-env` printed no environment: {error}"),
            },
        };
        environment.state = EnvironmentState::Failed;
        environment.error = Some(failure);
        status(&environment);
        Err(EnvironmentError::Build(Box::new(environment)))
    }
}

/// The `variables` of a shell from `source` as a change to the daemon's own
/// environment. The shell's `PATH` goes before the daemon's, as in
/// `nix develop`.
pub(super) fn resolved(
    source: EnvironmentSource,
    mut variables: BTreeMap<String, String>,
) -> ResolvedEnvironment {
    let inherited = std::env::var("PATH").unwrap_or_default();
    if !inherited.is_empty() {
        match variables.get_mut("PATH") {
            Some(path) => *path = format!("{path}:{inherited}"),
            None => {
                variables.insert("PATH".to_owned(), inherited);
            }
        }
    }
    ResolvedEnvironment {
        source,
        set: variables,
        unset: BTreeSet::new(),
    }
}

fn refused(error: RegisterError) -> EnvironmentError {
    EnvironmentError::Refused(error.to_string())
}

/// Runs `command`, keeps the last lines of its standard error in
/// `environment.log`, and returns its standard output once it succeeds.
async fn run(
    mut command: tokio::process::Command,
    environment: &mut EnvironmentStatus,
    status: &(dyn Fn(&EnvironmentStatus) + Sync),
) -> Result<Vec<u8>, String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run `nix`: {error}"))?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let read_stdout = async {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await.map(|_| bytes)
    };
    let read_stderr = async {
        let mut lines = BufReader::new(stderr).lines();
        let mut reported = Instant::now();
        while let Ok(Some(line)) = lines.next_line().await {
            if environment.log.len() == LOG_LINES {
                environment.log.remove(0);
            }
            environment.log.push(line);
            if reported.elapsed() >= STATUS_INTERVAL {
                status(environment);
                reported = Instant::now();
            }
        }
    };
    let (bytes, ()) = tokio::join!(read_stdout, read_stderr);
    let exit = child
        .wait()
        .await
        .map_err(|error| format!("cannot wait for `nix`: {error}"))?;
    if !exit.success() {
        return Err(format!("`nix print-dev-env` failed with {exit}"));
    }
    bytes.map_err(|error| format!("cannot read the output of `nix`: {error}"))
}

/// The exported variables of `nix print-dev-env --json` output, without
/// those of the build sandbox.
fn variables(stdout: &[u8]) -> Result<BTreeMap<String, String>, serde_json::Error> {
    let env: DevEnv = serde_json::from_slice(stdout)?;
    Ok(env
        .variables
        .into_iter()
        .filter(|(name, variable)| variable.kind == "exported" && !SANDBOX.contains(&name.as_str()))
        .filter_map(|(name, variable)| match variable.value {
            serde_json::Value::String(value) => Some((name, value)),
            _ => None,
        })
        .filter(|(name, value)| !(name == "PATH" && value == NO_PATH))
        .collect())
}

/// The cache key of `output` in the flake at `root`, or `None` when git
/// tracks no `flake.lock` there, since the inputs are then not pinned and
/// the flake does not see an untracked lock file.
async fn key(tools: &Tools, root: &Path, output: &str) -> Result<Option<String>, RegisterError> {
    let dir = crate::repository::utf8(root)?;
    let listed = tools
        .run_for(
            "git",
            &["-C", dir, "ls-files", "-z", "--", "flake.lock", "*.nix"],
            GIT_TIMEOUT,
        )
        .await?;
    let mut files: Vec<&str> = listed.split('\0').filter(|file| !file.is_empty()).collect();
    if !files.contains(&"flake.lock") {
        return Ok(None);
    }
    files.sort_unstable();
    files.dedup();
    let mut hasher = Sha256::new();
    for part in ["angelia-devshell-1", system().as_str(), output] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    for file in files {
        // A tracked file deleted from the disk counts as empty.
        let contents = read_optional(&root.join(file))
            .map_err(RegisterError::from)?
            .unwrap_or_default();
        hasher.update(file.as_bytes());
        hasher.update([0]);
        hasher.update(Sha256::digest(&contents));
    }
    Ok(Some(hex(&hasher.finalize())))
}

/// The Nix system of this build, such as `x86_64-linux` or `aarch64-darwin`.
pub fn system() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, EnrollError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(EnrollError::State {
            path: path.to_owned(),
            source,
        }),
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests;

/// Writes the file `prepare` names, if any, off the runtime thread.
async fn write(prepare: Option<(&Path, &str, &[u8])>) -> Result<(), EnvironmentError> {
    if let Some((dir, name, contents)) = prepare {
        enroll::store(dir, name, contents.to_vec()).await?;
    }
    Ok(())
}
