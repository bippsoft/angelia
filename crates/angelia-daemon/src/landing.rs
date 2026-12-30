//! The landing of a signed commit, under ADR 0020 and ADR 0076.
//!
//! [`verify`] checks the signature of an accepted answer with `gpgv`
//! against a keyring that `gpg --dearmor` builds from the file named by
//! `--signers-file`, so only a key the host's operator listed can land. A
//! daemon without that file lands nothing. The committer email of the
//! commit must be the email of a user ID of that key, as [`identity`]
//! checks.
//!
//! [`run`] then writes the signed commit into the repository and lands it
//! on the remote `origin`. It reads the tip of the target with
//! `git ls-remote` and stops when the tip is no longer the parent the
//! signer saw. It pushes the commit to `angelia/<task>` with a lease on
//! that branch. For a remote on GitHub it opens a pull request through the
//! [`Forge`] and waits until the required checks pass on the commit. It
//! then pushes the same commit to the target with
//! `--force-with-lease=<target>:<parent>`, so a target that moved in the
//! meantime refuses the push. A jj repository runs `jj git import` last.
//!
//! A landing that stops returns a [`LandingError`], whose
//! [`LandingError::stopped`] names the code and message that clients
//! receive under ADR 0085. Once the target holds the commit the landing
//! has landed, so a failed `jj git import` only reaches the log, and
//! [`Imports`] runs it again before the next landing on the repository.

use std::collections::HashSet;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use angelia_protocol::agent::{TaskLanded, TaskReport};
use angelia_protocol::repository::Vcs;
use angelia_protocol::signing::SigningBinding;
use angelia_protocol::task::{LandingStopCode, LandingStopped, TaskState};

use crate::enroll::EnrollError;
use crate::forge::{
    self, CheckState, Forge, ForgeError, NewPullRequest, PullRequestState, TaskBranch, Verdict,
};
use crate::repository::{RegisterError, Tools, utf8};

/// The remote a landing reads the target from and pushes to.
pub const REMOTE: &str = "origin";

/// How long `gpg`, `gpgv` and a local `git` command may take.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a `git ls-remote` or a `git push` may take.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(600);

/// How often and how long a landing waits on the forge.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// The pause between two reads of the required checks.
    pub poll: Duration,
    /// How long the required checks may take before the landing stops.
    pub checks: Duration,
    /// How long the forge may take to mark the pull request merged.
    pub merged: Duration,
}

impl Timing {
    pub const DEFAULT: Self = Self {
        poll: Duration::from_secs(30),
        checks: Duration::from_secs(6 * 60 * 60),
        merged: Duration::from_secs(120),
    };
}

/// What the daemon lands with, set once at its start.
#[derive(Clone)]
pub struct Config {
    /// The file of OpenPGP public keys that may sign a landing.
    pub signers: Option<PathBuf>,
    /// The client of GitHub, present when the daemon has a GitHub token.
    pub forge: Option<Arc<dyn Forge>>,
    pub timing: Timing,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            signers: None,
            forge: None,
            timing: Timing::DEFAULT,
        }
    }
}

/// Why a landing stopped before its target moved to the signed commit.
#[derive(Debug, thiserror::Error)]
pub enum LandingError {
    #[error(
        "the target {target} is at {} on `{REMOTE}`, not at the parent {expected} the signer saw",
        found.as_deref().unwrap_or("no commit")
    )]
    Moved {
        target: String,
        expected: String,
        found: Option<String>,
    },

    #[error(
        "the remote `{REMOTE}` is on GitHub at {0} and the daemon has no GitHub token, so no pull request can run the checks"
    )]
    NoForge(String),

    #[error("the required checks {} failed on the commit", .0.join(", "))]
    ChecksFailed(Vec<String>),

    #[error("the required checks did not pass within {} minutes", .0.as_secs() / 60)]
    ChecksTimedOut(Duration),

    #[error("the remote `{REMOTE}` refused the push to {reference}: {source}")]
    PushRefused {
        reference: String,
        source: RegisterError,
    },

    #[error(transparent)]
    Forge(#[from] ForgeError),

    #[error(transparent)]
    Tool(#[from] RegisterError),

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl LandingError {
    /// The stop a client receives for this error, with its code and the
    /// error as the message.
    pub fn stopped(&self) -> LandingStopped {
        let code = match self {
            LandingError::Moved { .. } => LandingStopCode::TargetMoved,
            LandingError::NoForge(_) => LandingStopCode::NoForge,
            LandingError::ChecksFailed(_) => LandingStopCode::ChecksFailed,
            LandingError::ChecksTimedOut(_) => LandingStopCode::ChecksTimedOut,
            LandingError::PushRefused { .. } => LandingStopCode::PushRefused,
            LandingError::Forge(_) => LandingStopCode::ForgeFailed,
            LandingError::Tool(_) | LandingError::State(_) => LandingStopCode::Failed,
        };
        stop(code, &self.to_string())
    }
}

/// The longest message of a stop, in bytes, since a refused push can carry
/// the whole output of a remote hook.
const STOP_MESSAGE: usize = 2000;

/// A stop with `code` and `message`, which is cut at [`STOP_MESSAGE`] bytes
/// and never left empty.
pub fn stop(code: LandingStopCode, message: &str) -> LandingStopped {
    let mut end = message.len().min(STOP_MESSAGE);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let message = match message[..end].trim() {
        "" => "the landing stopped".to_owned(),
        cut => cut.to_owned(),
    };
    LandingStopped { code, message }
}

/// A directory in the state directory, mode 0700, that goes when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(state: &Path) -> Result<Self, EnrollError> {
        let path = state.join(format!("landing-{}", uuid::Uuid::now_v7()));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|source| EnrollError::State {
                path: path.clone(),
                source,
            })?;
        Ok(Self(path))
    }

    /// Writes `bytes` to `name` in the directory and returns its path.
    fn write(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, EnrollError> {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).map_err(|source| EnrollError::State {
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Verifies `signature` over `payload` against the keys in `signers`, checks
/// that `committer` is an email of a user ID of the key that made it, and
/// returns the fingerprint of its primary key.
pub async fn verify(
    tools: &Tools,
    state: &Path,
    signers: Option<&Path>,
    payload: &[u8],
    signature: &str,
    committer: &str,
) -> Result<String, String> {
    let Some(signers) = signers else {
        return Err(
            "no key may land on this daemon, since it runs without `--signers-file`".to_owned(),
        );
    };
    let scratch = Scratch::new(state).map_err(|error| error.to_string())?;
    let files = (
        scratch.write("payload", payload),
        scratch.write("signature.asc", signature.as_bytes()),
    );
    let (Ok(payload), Ok(signature)) = files else {
        return Err("the payload and signature cannot be written".to_owned());
    };
    let keyring = scratch.0.join("signers.gpg");
    let paths = (
        utf8(&scratch.0),
        utf8(&keyring),
        utf8(signers),
        utf8(&payload),
        utf8(&signature),
    );
    let (Ok(home), Ok(keyring), Ok(listed), Ok(payload), Ok(signature)) = paths else {
        return Err("a path of the verification is not UTF-8".to_owned());
    };
    dearmor(tools, home, keyring, listed).await?;
    let check = [
        "--homedir",
        home,
        "--keyring",
        keyring,
        "--status-fd",
        "1",
        signature,
        payload,
    ];
    let status = tools
        .output_for("gpgv", &check, &[], LOCAL_TIMEOUT)
        .await
        .map_err(|error| format!("the signature is not good from a key in {listed}: {error}"))?;
    let primary = signer(&String::from_utf8_lossy(&status))?;
    let ids = identity::list(tools, home, keyring).await?;
    identity::check(&ids, Some(primary.as_str()), committer)?;
    Ok(primary)
}

/// Builds the binary keyring `keyring` from the keys in the file `listed`.
async fn dearmor(tools: &Tools, home: &str, keyring: &str, listed: &str) -> Result<(), String> {
    let args = [
        "--homedir",
        home,
        "--batch",
        "--no-tty",
        "--quiet",
        "--yes",
        "--dearmor",
        "--output",
        keyring,
        listed,
    ];
    tools
        .output_for("gpg", &args, &[], LOCAL_TIMEOUT)
        .await
        .map(drop)
        .map_err(|error| format!("the keys in {listed} cannot be read: {error}"))
}

/// The primary key fingerprint of the one good signature `gpgv` reported in
/// `status`.
fn signer(status: &str) -> Result<String, String> {
    let mut signatures = 0;
    let mut good = false;
    let mut primary = None;
    for line in status.lines() {
        let Some(rest) = line.strip_prefix("[GNUPG:] ") else {
            continue;
        };
        let mut fields = rest.split(' ');
        match fields.next() {
            Some("NEWSIG") => signatures += 1,
            Some("GOODSIG") => good = true,
            // The fingerprint, the date, the time, the expiry, the version,
            // a reserved field, the algorithms, the class and the primary
            // key's fingerprint.
            Some("VALIDSIG") => {
                let fields: Vec<&str> = fields.collect();
                if fields.get(8) == Some(&"00") {
                    primary = fields.get(9).map(|primary| (*primary).to_owned());
                }
            }
            Some(word @ ("BADSIG" | "ERRSIG" | "EXPSIG" | "EXPKEYSIG" | "REVKEYSIG")) => {
                return Err(format!("`gpgv` reported {word}"));
            }
            _ => {}
        }
    }
    match primary {
        Some(primary) if good && signatures == 1 => Ok(primary),
        _ if signatures != 1 => Err(format!(
            "the answer holds {signatures} signatures instead of one"
        )),
        _ => Err("`gpgv` reported no good signature over the commit".to_owned()),
    }
}

/// A signed commit to land and where it lands.
pub struct Job {
    pub tools: Tools,
    pub state: PathBuf,
    /// The root of the registered repository, whose remote the landing uses.
    pub root: String,
    pub vcs: Vcs,
    pub binding: SigningBinding,
    /// The bytes of the signed commit object.
    pub commit: Vec<u8>,
    /// The first line of the message.
    pub summary: String,
    /// The fingerprint of the key that signed the commit.
    pub signer: String,
    pub timing: Timing,
}

/// The forge of the remote and the repository on it, when it has one.
pub type ForgeTarget = (Arc<dyn Forge>, forge::Repository);

/// The forge of the remote of `job`. A remote on GitHub needs `forge`, and
/// any other remote has none.
pub async fn forge_of(
    job: &Job,
    forge: Option<Arc<dyn Forge>>,
) -> Result<Option<ForgeTarget>, LandingError> {
    let url = git(
        &job.tools,
        &job.root,
        &["remote", "get-url", REMOTE],
        LOCAL_TIMEOUT,
    )
    .await?;
    match (github_path(&url), forge) {
        (Some(path), Some(forge)) => Ok(Some((forge, forge::Repository { path }))),
        (Some(path), None) => Err(LandingError::NoForge(path)),
        (None, _) => Ok(None),
    }
}

/// The `owner/name` of a remote URL on github.com, as `git` writes it for
/// SSH, for an SSH URL or for HTTPS.
pub fn github_path(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.strip_prefix("https://github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(owner), Some(name), None) if !owner.is_empty() && !name.is_empty() => {
            Some(format!("{owner}/{name}"))
        }
        _ => None,
    }
}

/// What a landing did.
#[derive(Debug, PartialEq, Eq)]
pub struct Landed {
    pub commit: String,
    /// Where a person opens the pull request.
    pub pull_request: Option<String>,
    /// Whether jj imported the moved target, which is false only when
    /// `jj git import` failed in a jj repository.
    pub imported: bool,
}

/// Lands `job` through `forge` and returns the report of its task. That is
/// `landed` with the landing once the target holds the commit, and `review`
/// with the stop otherwise. The landing first runs the import its
/// repository owes, and a failed import after the fast-forward leaves one
/// owed.
pub async fn land(job: &Job, forge: Option<Arc<dyn Forge>>, imports: &Imports) -> TaskReport {
    let task = &job.binding.task;
    imports.settle(&job.tools, &job.root).await;
    let landed = match forge_of(job, forge).await {
        Ok(forge) => run(job, forge).await,
        Err(error) => Err(error),
    };
    let (state, landed, stopped) = match landed {
        Ok(landed) => {
            println!(
                "Landed task {task} as {} on {}.",
                landed.commit, job.binding.target
            );
            if !landed.imported {
                imports.owe(&job.root);
            }
            let landed = TaskLanded {
                repository: job.binding.repository.clone(),
                target: job.binding.target.clone(),
                commit: landed.commit,
                signer: job.signer.clone(),
            };
            (TaskState::Landed, Some(landed), None)
        }
        Err(error) => {
            eprintln!("The landing of task {task} stopped: {error}.");
            (TaskState::Review, None, Some(error.stopped()))
        }
    };
    TaskReport {
        task: task.clone(),
        state,
        landed,
        stopped,
    }
}

/// Lands the signed commit of `job` on the remote, through `forge` when the
/// remote has one.
pub async fn run(job: &Job, forge: Option<ForgeTarget>) -> Result<Landed, LandingError> {
    let tools = &job.tools;
    let root = job.root.as_str();
    let target = job.binding.target.as_str();
    let parent = job.binding.parent.as_str();
    let commit = write(job).await?;
    check_tip(job).await?;

    let branch = TaskBranch::new(job.binding.task.as_str())?;
    let task_ref = format!("refs/heads/{}", branch.as_str());
    let held = remote_tip(tools, root, &task_ref).await?;
    push(tools, root, &commit, &task_ref, held.as_deref()).await?;
    println!(
        "Pushed the landing commit {commit} of task {} to {task_ref}.",
        job.binding.task
    );

    let base = target.strip_prefix("refs/heads/").unwrap_or(target);
    let mut pull_request = None;
    if let Some((forge, repository)) = &forge {
        let request = NewPullRequest {
            head: branch,
            base: base.to_owned(),
            title: job.summary.clone(),
            body: format!(
                "Angelia lands this commit by fast-forward once the required checks pass. It is signed by the key {}.",
                job.signer
            ),
        };
        let opened = forge.open_pull_request(repository, &request).await?;
        println!(
            "Opened the pull request {} for task {}, and waiting for its checks.",
            opened.url, job.binding.task
        );
        checks(forge.as_ref(), repository, base, &commit, job.timing).await?;
        pull_request = Some(opened);
    }

    if let Err(error) = push(tools, root, &commit, target, Some(parent)).await {
        // A lease that failed means the target moved since the last read.
        check_tip(job).await?;
        return Err(error);
    }
    println!(
        "Fast-forwarded {target} to {commit} for task {}.",
        job.binding.task
    );

    if let (Some((forge, repository)), Some(opened)) = (&forge, &pull_request) {
        merged(forge.as_ref(), repository, opened.number, job.timing).await;
    }
    // The target holds the commit, so the landing has landed whatever
    // the import does.
    let imported = match job.vcs {
        Vcs::Jj => match import(tools, root).await {
            Ok(()) => true,
            Err(error) => {
                eprintln!(
                    "The target {target} holds {commit}, and `jj git import` failed in {root}, so the next landing on the repository imports again: {error}."
                );
                false
            }
        },
        Vcs::Git => true,
    };
    Ok(Landed {
        commit,
        pull_request: pull_request.map(|opened| opened.url),
        imported,
    })
}

/// Runs `jj git import` at `root`, so jj sees the refs git holds.
async fn import(tools: &Tools, root: &str) -> Result<(), RegisterError> {
    let args = ["--color=never", "--no-pager", "-R", root, "git", "import"];
    tools.run_for("jj", &args, LOCAL_TIMEOUT).await.map(drop)
}

/// The roots of the jj repositories whose `jj git import` failed after a
/// landing moved their target. The daemon keeps them in memory and runs
/// the import again before the next landing or `landing/start` on the
/// repository.
#[derive(Clone, Debug, Default)]
pub struct Imports(Arc<Mutex<HashSet<String>>>);

impl Imports {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that the repository at `root` owes an import.
    pub fn owe(&self, root: &str) {
        self.lock().insert(root.to_owned());
    }

    /// Whether the repository at `root` owes an import.
    pub fn owes(&self, root: &str) -> bool {
        self.lock().contains(root)
    }

    /// Runs the import the repository at `root` owes, if any. A failure
    /// reaches the log and leaves the import owed.
    pub async fn settle(&self, tools: &Tools, root: &str) {
        if !self.owes(root) {
            return;
        }
        match import(tools, root).await {
            Ok(()) => {
                self.lock().remove(root);
                println!("Imported the refs of {root} into jj, which a landing owed.");
            }
            Err(error) => eprintln!("`jj git import` failed again in {root}: {error}."),
        }
    }
}

/// Writes the signed commit into the object store and returns its id.
async fn write(job: &Job) -> Result<String, LandingError> {
    let scratch = Scratch::new(&job.state)?;
    let file = scratch.write("commit", &job.commit)?;
    let args = ["hash-object", "-t", "commit", "-w", utf8(&file)?];
    let commit = git(&job.tools, &job.root, &args, LOCAL_TIMEOUT).await?;
    forge::check_sha(&commit)?;
    Ok(commit)
}

/// Fails unless the target is still at the parent of the signed commit.
async fn check_tip(job: &Job) -> Result<(), LandingError> {
    let target = &job.binding.target;
    let found = remote_tip(&job.tools, &job.root, target).await?;
    if found.as_deref() == Some(job.binding.parent.as_str()) {
        return Ok(());
    }
    Err(LandingError::Moved {
        target: target.clone(),
        expected: job.binding.parent.clone(),
        found,
    })
}

/// Waits until every required check of `base` passed on `commit`.
async fn checks(
    forge: &dyn Forge,
    repository: &forge::Repository,
    base: &str,
    commit: &str,
    timing: Timing,
) -> Result<(), LandingError> {
    let started = Instant::now();
    loop {
        let read = async {
            let rules = forge.branch_rules(repository, base).await?;
            forge
                .checks(repository, commit, &rules.required_checks)
                .await
        };
        match read.await {
            Ok(results) => match forge::verdict(&results) {
                Verdict::Passed => return Ok(()),
                Verdict::Failed => {
                    let failed = results
                        .into_iter()
                        .filter(|result| result.state == CheckState::Failed)
                        .map(|result| result.check.name)
                        .collect();
                    return Err(LandingError::ChecksFailed(failed));
                }
                Verdict::Waiting => {}
            },
            Err(error) if error.is_transient() => {
                eprintln!("Cannot read the checks of {commit} yet: {error}.");
            }
            Err(error) => return Err(error.into()),
        }
        if started.elapsed() >= timing.checks {
            return Err(LandingError::ChecksTimedOut(timing.checks));
        }
        tokio::time::sleep(timing.poll).await;
    }
}

/// Waits a while for the forge to mark the pull request merged, which only
/// shows in the log, since the target already holds the commit.
async fn merged(forge: &dyn Forge, repository: &forge::Repository, number: u64, timing: Timing) {
    let started = Instant::now();
    loop {
        match forge.pull_request(repository, number).await {
            Ok(read) if read.state == PullRequestState::Merged => {
                println!("The forge marked the pull request {} merged.", read.url);
                return;
            }
            Ok(_) => {}
            Err(error) => eprintln!("Cannot read the pull request {number}: {error}."),
        }
        if started.elapsed() >= timing.merged {
            eprintln!("The forge did not mark the pull request {number} merged.");
            return;
        }
        tokio::time::sleep(timing.poll.min(timing.merged)).await;
    }
}

async fn git(
    tools: &Tools,
    dir: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, RegisterError> {
    let mut all = vec!["-C", dir];
    all.extend_from_slice(args);
    tools.run_for("git", &all, timeout).await
}

/// The commit `reference` names on the remote, if it exists there.
async fn remote_tip(
    tools: &Tools,
    dir: &str,
    reference: &str,
) -> Result<Option<String>, LandingError> {
    let args = ["ls-remote", "--refs", REMOTE, reference];
    let listed = git(tools, dir, &args, NETWORK_TIMEOUT).await?;
    Ok(listed.lines().find_map(|line| {
        let (commit, name) = line.split_once('\t')?;
        (name == reference).then(|| commit.to_owned())
    }))
}

/// The branch `requested`, or the branch `HEAD` names on the remote when it
/// is `None`, with its tip there, for `landing/target` of ADR 0090. The
/// repository at `dir` lacks that tip when the target moved since its last
/// fetch, so it fetches the branch then, and the tip is in the repository
/// once this returns. The error is the reason a client reads.
pub async fn target_tip(
    tools: &Tools,
    dir: &str,
    requested: Option<&str>,
) -> Result<(String, String), String> {
    let target = match requested {
        Some(target) => target.to_owned(),
        None => {
            let args = ["ls-remote", "--symref", REMOTE, "HEAD"];
            let listed = git(tools, dir, &args, NETWORK_TIMEOUT)
                .await
                .map_err(|error| error.to_string())?;
            listed
                .lines()
                .find_map(|line| line.strip_prefix("ref: ")?.strip_suffix("\tHEAD"))
                .filter(|reference| reference.starts_with("refs/heads/"))
                .map(str::to_owned)
                .ok_or_else(|| {
                    format!("`{REMOTE}` names no branch as its `HEAD`, so name the target")
                })?
        }
    };
    let tip = remote_tip(tools, dir, &target)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("`{REMOTE}` has no branch {target}"))?;
    let object = format!("{tip}^{{commit}}");
    let held = ["cat-file", "-e", object.as_str()];
    if git(tools, dir, &held, LOCAL_TIMEOUT).await.is_err() {
        let fetch = ["fetch", "--quiet", "--no-tags", REMOTE, target.as_str()];
        git(tools, dir, &fetch, NETWORK_TIMEOUT)
            .await
            .map_err(|error| format!("cannot fetch {target} from `{REMOTE}`: {error}"))?;
        git(tools, dir, &held, LOCAL_TIMEOUT).await.map_err(|_| {
            format!("the fetch of {target} from `{REMOTE}` did not bring its tip {tip}")
        })?;
    }
    Ok((target, tip))
}

/// Pushes `commit` to `reference` on the remote, leased on `expected`, so
/// the push fails unless the remote holds `expected` there, or nothing
/// when it is `None`.
async fn push(
    tools: &Tools,
    dir: &str,
    commit: &str,
    reference: &str,
    expected: Option<&str>,
) -> Result<(), LandingError> {
    let lease = format!("--force-with-lease={reference}:{}", expected.unwrap_or(""));
    let refspec = format!("{commit}:{reference}");
    let args = ["push", "--porcelain", &lease, REMOTE, &refspec];
    git(tools, dir, &args, NETWORK_TIMEOUT)
        .await
        .map(drop)
        .map_err(|source| LandingError::PushRefused {
            reference: reference.to_owned(),
            source,
        })
}

pub mod identity;

#[cfg(test)]
pub(crate) mod tests;
