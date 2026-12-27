//! The workspace of each task, under ADR 0017 and ADR 0057.
//!
//! A workspace lives at `workspaces/<task>` in the state directory and
//! starts from one commit, its base. In a jj repository the base is the
//! parent of the working-copy commit at the repository root, and the daemon
//! runs `jj workspace add --colocate`, which is also a git worktree. In a
//! git repository the base is `HEAD`, and the daemon runs
//! `git worktree add --detach`. Either way the workspace keeps intermediate
//! commits unsigned, through `signing.behavior = "drop"` in its jj
//! configuration and `commit.gpgsign = false` in its git worktree
//! configuration.
//!
//! Removal refuses a workspace that holds changes since its base unless the
//! client forces it. A forced removal of a git workspace with changes first
//! keeps its files and its `HEAD` in `refs/angelia/removed/<task>`. The
//! records live in `workspaces.json` in the state directory, mode 0600, and
//! are written whole on every change. One lock covers every creation and
//! removal, so two requests for one task cannot interleave.

use std::path::{Path, PathBuf};
use std::time::Duration;

use angelia_protocol::repository::{Repository, RepositoryId, Vcs};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{ErrorObject, error_code};
use serde::{Deserialize, Serialize};

use crate::enroll::{self, EnrollError};
use crate::repository::{self, RegisterError, Registry, Tools, canonical, utf8};

/// The file in the state directory holding the records.
pub const FILE: &str = "workspaces.json";

/// The directory in the state directory holding the workspaces.
pub const DIR: &str = "workspaces";

/// How long a checkout, a snapshot or a removal may run, since each one
/// touches every file of the tree.
const TREE_TIMEOUT: Duration = Duration::from_secs(600);

/// The jj template that prints a commit as one line of JSON.
const COMMIT: &str = r#"json(self) ++ "\n""#;

/// Why a workspace was not created or removed.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error(
        "`{0}` is not a task id, which holds only ASCII letters, digits and `-`, starts with a letter or digit, and has at most 64 characters"
    )]
    TaskId(String),

    #[error("no repository `{0}` is registered on this daemon")]
    UnknownRepository(String),

    #[error("`{0}` is not the full hexadecimal id of a git tree in this workspace")]
    Tree(String),

    #[error("`{0}` is not the full hexadecimal id of a git commit in this workspace")]
    Commit(String),

    #[error("{0}")]
    Refused(String),

    #[error(transparent)]
    Tool(#[from] RegisterError),

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl WorkspaceError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            WorkspaceError::TaskId(_)
            | WorkspaceError::UnknownRepository(_)
            | WorkspaceError::Tree(_)
            | WorkspaceError::Commit(_) => error_code::INVALID_PARAMS,
            WorkspaceError::State(_) => error_code::INTERNAL_ERROR,
            WorkspaceError::Refused(_) | WorkspaceError::Tool(_) => error_code::WORKSPACE_REFUSED,
        };
        ErrorObject::new(code, self.to_string())
    }
}

/// Fails unless `task` can name a directory, a jj workspace and a git
/// worktree as it is.
fn check_task(task: &TaskId) -> Result<(), WorkspaceError> {
    let id = task.as_str();
    let fits = id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if fits {
        Ok(())
    } else {
        Err(WorkspaceError::TaskId(id.to_owned()))
    }
}

/// The members of a commit the daemon reads from the `jj` template.
#[derive(Deserialize)]
struct JjCommit {
    parents: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    workspaces: Vec<Workspace>,
}

/// The workspaces of this daemon and the file that keeps them.
pub struct Workspaces {
    state: PathBuf,
    workspaces: tokio::sync::Mutex<Vec<Workspace>>,
}

impl Workspaces {
    /// Reads the records from the state directory. A missing file holds none.
    pub fn load(state: &Path) -> Result<Self, EnrollError> {
        let stored: Stored = repository::read_state(state, FILE)?;
        Ok(Self {
            state: state.to_owned(),
            workspaces: tokio::sync::Mutex::new(stored.workspaces),
        })
    }

    /// Creates the workspace of `task` in `repository`. A task that already
    /// has its workspace there gets that one back, so a client can repeat
    /// a request whose answer it lost.
    pub async fn create(
        &self,
        registry: &Registry,
        task: &TaskId,
        repository: &RepositoryId,
    ) -> Result<Workspace, WorkspaceError> {
        check_task(task)?;
        let mut workspaces = self.workspaces.lock().await;
        if let Some(known) = workspaces.iter().find(|known| known.task == *task) {
            if known.repository == *repository {
                return Ok(known.clone());
            }
            return Err(WorkspaceError::Refused(format!(
                "the task {task} already has a workspace in the repository {}",
                known.repository
            )));
        }
        let repo = registry
            .get(repository)
            .ok_or_else(|| WorkspaceError::UnknownRepository(repository.to_string()))?;
        let dir = self.state.join(DIR);
        std::fs::DirBuilder::new()
            .recursive(true)
            .create(&dir)
            .map_err(|source| EnrollError::State {
                path: dir.clone(),
                source,
            })?;
        let path = canonical(&dir)?.join(task.as_str());
        if path.exists() {
            return Err(WorkspaceError::Refused(format!(
                "{} already exists, so remove what an earlier attempt left there",
                path.display()
            )));
        }

        let tools = registry.tools();
        let base = base(tools, &repo).await?;
        let workspace = Workspace {
            task: task.clone(),
            repository: repository.clone(),
            vcs: repo.vcs,
            path: utf8(&path)?.to_owned(),
            base,
        };
        let mut updated = workspaces.clone();
        updated.push(workspace.clone());
        let made = match add(tools, &repo, task, &path, &workspace.base).await {
            Ok(()) => configure(tools, &repo, &path).await,
            Err(error) => Err(error),
        };
        let made = match made {
            Ok(()) => self.save(&updated).await,
            Err(error) => Err(error),
        };
        if let Err(error) = made {
            // Nothing records the workspace, so whatever part of it this
            // request made goes again, and a repeated request starts afresh.
            if path.exists() {
                let _ = discard(tools, &repo, &workspace).await;
                let _ = remove_dir(&path);
            }
            return Err(error);
        }
        *workspaces = updated;
        Ok(workspace)
    }

    /// The workspace of `task`, if it has one.
    pub async fn get(&self, task: &TaskId) -> Option<Workspace> {
        let workspaces = self.workspaces.lock().await;
        workspaces.iter().find(|known| known.task == *task).cloned()
    }

    /// The workspace of `task`, which has to be present at its path. The
    /// lock is held only for the lookup, so a read never waits for a
    /// checkout.
    async fn present(&self, task: &TaskId) -> Result<Workspace, WorkspaceError> {
        let workspace = self
            .get(task)
            .await
            .ok_or_else(|| WorkspaceError::Refused(format!("the task {task} has no workspace")))?;
        if !Path::new(&workspace.path).is_dir() {
            return Err(WorkspaceError::Refused(format!(
                "the workspace of task {task} is missing from {}",
                workspace.path
            )));
        }
        Ok(workspace)
    }

    /// Removes the workspace of `task`, and returns false when the task has
    /// none. Without `force` a workspace that holds changes since its base
    /// is refused.
    pub async fn remove(
        &self,
        registry: &Registry,
        task: &TaskId,
        force: bool,
    ) -> Result<bool, WorkspaceError> {
        check_task(task)?;
        let mut workspaces = self.workspaces.lock().await;
        let Some(index) = workspaces.iter().position(|known| known.task == *task) else {
            return Ok(false);
        };
        let workspace = workspaces[index].clone();
        let repo = registry
            .get(&workspace.repository)
            .ok_or_else(|| WorkspaceError::UnknownRepository(workspace.repository.to_string()))?;
        // A repository registered again keeps the version control its
        // workspaces were made with.
        let repo = Repository {
            vcs: workspace.vcs,
            ..repo
        };
        let tools = registry.tools();
        // A check in jj snapshots the working copy, so even a forced removal
        // keeps the agent's files in a jj commit.
        let changed = if Path::new(&workspace.path).exists() {
            changed(tools, &repo, &workspace).await
        } else {
            Ok(false)
        };
        let changed = match changed {
            Ok(changed) => changed,
            // A forced removal goes ahead in a workspace the check cannot
            // read, and then nothing is kept.
            Err(_) if force => false,
            Err(error) => return Err(error),
        };
        if !force && changed {
            return Err(WorkspaceError::Refused(format!(
                "the workspace of task {task} holds changes since its base {}, so only a removal with `force` takes it away",
                workspace.base
            )));
        }
        // In git the agent's files and commits go into a ref first, and a
        // workspace whose files cannot be kept stays.
        if changed && repo.vcs == Vcs::Git {
            removed::keep(tools, &workspace).await.map_err(|error| {
                WorkspaceError::Refused(format!(
                    "the workspace of task {task} stays, since its files could not be kept in {}{task}: {error}",
                    removed::PREFIX
                ))
            })?;
        }
        discard(tools, &repo, &workspace).await?;
        let mut updated = workspaces.clone();
        updated.remove(index);
        self.save(&updated).await?;
        *workspaces = updated;
        Ok(true)
    }

    async fn save(&self, workspaces: &[Workspace]) -> Result<(), WorkspaceError> {
        let text = serde_json::to_vec_pretty(&Stored {
            workspaces: workspaces.to_vec(),
        })
        .expect("the records serialize");
        Ok(enroll::store(&self.state, FILE, text).await?)
    }
}

/// Runs `jj` without colors or a pager.
async fn jj(tools: &Tools, args: &[&str], timeout: Duration) -> Result<String, RegisterError> {
    let mut all = vec!["--color=never", "--no-pager"];
    all.extend_from_slice(args);
    tools.run_for("jj", &all, timeout).await
}

async fn git(tools: &Tools, dir: &str, args: &[&str]) -> Result<String, RegisterError> {
    let mut all = vec!["-C", dir];
    all.extend_from_slice(args);
    tools.run_for("git", &all, TREE_TIMEOUT).await
}

/// The commit a new workspace of `repo` starts from.
async fn base(tools: &Tools, repo: &Repository) -> Result<String, WorkspaceError> {
    let no_commit = || {
        WorkspaceError::Refused(format!(
            "the repository at {} has no commit to start a workspace from",
            repo.path
        ))
    };
    match repo.vcs {
        Vcs::Git => git(
            tools,
            repo.path.as_str(),
            &["rev-parse", "--verify", "HEAD^{commit}"],
        )
        .await
        .map_err(|_| no_commit()),
        Vcs::Jj => {
            let root = repo.path.as_str();
            let args = [
                "-R",
                root,
                "--ignore-working-copy",
                "log",
                "--no-graph",
                "-r",
                "@",
                "-T",
                COMMIT,
            ];
            let output = jj(tools, &args, TREE_TIMEOUT).await?;
            let commit: JjCommit =
                serde_json::from_str(&output).map_err(|error| RegisterError::Tool {
                    tool: "jj",
                    message: format!("unexpected output `{output}`: {error}"),
                })?;
            match commit.parents.as_slice() {
                [parent] if parent.chars().all(|c| c == '0') => Err(no_commit()),
                [parent] => Ok(parent.clone()),
                parents => Err(WorkspaceError::Refused(format!(
                    "the working-copy commit of the repository at {} has {} parents, so it names no single base",
                    repo.path,
                    parents.len()
                ))),
            }
        }
    }
}

/// Makes the workspace of `task` at `path`, checked out at `base`.
async fn add(
    tools: &Tools,
    repo: &Repository,
    task: &TaskId,
    path: &Path,
    base: &str,
) -> Result<(), WorkspaceError> {
    let path = utf8(path)?;
    match repo.vcs {
        Vcs::Jj => {
            let name = format!("--name={task}");
            let root = repo.path.as_str();
            // The command writes the first working-copy commit itself,
            // before the workspace has a configuration of its own.
            let args = [
                "-R",
                root,
                "--config",
                "signing.behavior=drop",
                "workspace",
                "add",
                "--colocate",
                &name,
                "-r",
                base,
                path,
            ];
            jj(tools, &args, TREE_TIMEOUT).await?;
        }
        Vcs::Git => {
            git(
                tools,
                repo.path.as_str(),
                &["worktree", "add", "--detach", path, base],
            )
            .await?;
        }
    }
    Ok(())
}

/// Keeps the intermediate commits of the workspace at `path` unsigned.
async fn configure(tools: &Tools, repo: &Repository, path: &Path) -> Result<(), WorkspaceError> {
    let path = utf8(path)?;
    if repo.vcs == Vcs::Jj {
        let args = [
            "-R",
            path,
            "--ignore-working-copy",
            "config",
            "set",
            "--workspace",
            "signing.behavior",
            "drop",
        ];
        jj(tools, &args, TREE_TIMEOUT).await?;
    }
    // `--worktree` needs the extension in the repository's shared config.
    git(
        tools,
        repo.path.as_str(),
        &["config", "extensions.worktreeConfig", "true"],
    )
    .await?;
    git(
        tools,
        path,
        &["config", "--worktree", "commit.gpgsign", "false"],
    )
    .await?;
    Ok(())
}

/// Whether the workspace holds changes since its base.
async fn changed(
    tools: &Tools,
    repo: &Repository,
    workspace: &Workspace,
) -> Result<bool, WorkspaceError> {
    let path = workspace.path.as_str();
    match repo.vcs {
        Vcs::Jj => {
            // Without `--ignore-working-copy`, so the files are snapshotted.
            let revset = format!("{}..@ ~ empty()", workspace.base);
            let args = ["-R", path, "log", "--no-graph", "-r", &revset, "-T", COMMIT];
            Ok(!jj(tools, &args, TREE_TIMEOUT).await?.is_empty())
        }
        Vcs::Git => {
            let status = git(tools, path, &["status", "--porcelain"]).await?;
            let head = git(tools, path, &["rev-parse", "HEAD"]).await?;
            Ok(!status.is_empty() || head != workspace.base)
        }
    }
}

/// Removes the workspace from its repository and from the disk.
async fn discard(
    tools: &Tools,
    repo: &Repository,
    workspace: &Workspace,
) -> Result<(), WorkspaceError> {
    let path = workspace.path.as_str();
    let task = workspace.task.as_str();
    let present = Path::new(path).exists();
    match repo.vcs {
        Vcs::Jj => {
            let config = if present {
                let args = [
                    "-R",
                    path,
                    "--ignore-working-copy",
                    "config",
                    "path",
                    "--workspace",
                ];
                jj(tools, &args, TREE_TIMEOUT).await.ok()
            } else {
                None
            };
            let root = repo.path.as_str();
            let args = [
                "-R",
                root,
                "--ignore-working-copy",
                "workspace",
                "forget",
                task,
            ];
            jj(tools, &args, TREE_TIMEOUT).await?;
            // `jj` removed the git worktree and left the files.
            remove_dir(Path::new(path))?;
            if let Some(config) = config.map(PathBuf::from) {
                let _ = std::fs::remove_file(&config);
                if let Some(parent) = config.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
        }
        Vcs::Git if present => {
            git(
                tools,
                repo.path.as_str(),
                &["worktree", "remove", "--force", path],
            )
            .await?;
        }
        Vcs::Git => {
            git(tools, repo.path.as_str(), &["worktree", "prune"]).await?;
        }
    }
    Ok(())
}

fn remove_dir(path: &Path) -> Result<(), EnrollError> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(EnrollError::State {
            path: path.to_owned(),
            source: error,
        }),
        _ => Ok(()),
    }
}

mod diff;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the signing requests of issue #46 carry the payload"
    )
)]
pub mod landing;
mod removed;

#[cfg(test)]
mod tests;
