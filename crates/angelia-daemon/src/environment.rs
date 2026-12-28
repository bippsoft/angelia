//! The environment of each task, under ADR 0018, ADR 0061, ADR 0062 and
//! ADR 0066.
//!
//! Before an agent starts, the daemon resolves the environment of its task
//! inside the task workspace. ADR 0018 orders the sources, and each source
//! has its own module that answers `None` when the workspace does not use
//! it, so the next one is tried. This build knows an approved `.envrc` in
//! [`envrc`], the flake devShell in [`flake`] and the generated fallback
//! flake in [`fallback`]. A workspace with `devenv.nix` and neither of the
//! first two is refused with a status naming the source `devenv`, since
//! devenv arrives in M2. Before any source, the
//! daemon clears the write bits of `flake.nix` and `flake.lock` in the
//! workspace, which ADR 0018 forbids an agent to edit.
//!
//! A [`ResolvedEnvironment`] is a change to the daemon's own environment,
//! the variables to set and the ones to remove. Applied to a process, it
//! gives that process the environment a shell of the user has in the same
//! worktree.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use angelia_protocol::environment::{
    Environment, EnvironmentSource, EnvironmentState, EnvironmentStatus, EnvrcApprovalRequest,
    FlakeShell,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{ErrorObject, error_code};

use crate::enroll::EnrollError;
use crate::repository::Tools;

pub mod envrc;
pub mod fallback;
pub mod flake;
pub mod record;

/// The variables direnv keeps its own state in. The daemon's environment
/// may hold them from a shell it was started in, and direnv would then
/// unload that shell's environment first, so they never pass from the
/// daemon to a task.
pub const DIRENV_STATE: [&str; 4] = ["DIRENV_DIR", "DIRENV_DIFF", "DIRENV_FILE", "DIRENV_WATCHES"];

/// The environment of a task, as a change to the daemon's own environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEnvironment {
    /// Where the environment came from.
    pub source: EnvironmentSource,
    /// The variables to set, with their values.
    pub set: BTreeMap<String, String>,
    /// The variables to remove.
    pub unset: BTreeSet<String>,
}

impl ResolvedEnvironment {
    /// Gives `command` this environment on top of the daemon's own.
    pub fn apply(&self, command: &mut tokio::process::Command) {
        for name in DIRENV_STATE
            .iter()
            .copied()
            .chain(self.unset.iter().map(String::as_str))
        {
            command.env_remove(name);
        }
        command.envs(&self.set);
    }

    /// What a client learns of this environment, which leaves out the
    /// values.
    pub fn describe(&self, task: TaskId) -> Environment {
        Environment {
            task,
            source: self.source,
            set: self.set.keys().cloned().collect(),
            unset: self.unset.iter().cloned().collect(),
            flake: None,
        }
    }
}

/// Why an environment was not resolved or an approval was not recorded.
#[derive(Debug, thiserror::Error)]
pub enum EnvironmentError {
    #[error(
        "the .envrc at {} has the SHA-256 {}, which the repository {} has no approval for",
        .0.path, .0.sha256, .0.repository
    )]
    Unapproved(Box<EnvrcApprovalRequest>),

    #[error("{0}")]
    Refused(String),

    #[error(
        "the devShell {} did not build: {}",
        .0.shell,
        .0.error.as_deref().unwrap_or("no reason given")
    )]
    Build(Box<EnvironmentStatus>),

    /// A source this daemon does not build yet, with the status a client
    /// shows for it.
    #[error("{}", .0.error.as_deref().unwrap_or("this daemon does not build the environment"))]
    Unsupported(Box<EnvironmentStatus>),

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl EnvironmentError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            EnvironmentError::Unapproved(_) => error_code::ENVRC_UNAPPROVED,
            EnvironmentError::Refused(_)
            | EnvironmentError::Build(_)
            | EnvironmentError::Unsupported(_) => error_code::ENVIRONMENT_REFUSED,
            EnvironmentError::State(_) => error_code::INTERNAL_ERROR,
        };
        let mut error = ErrorObject::new(code, self.to_string());
        match self {
            EnvironmentError::Unapproved(request) => {
                error.data = serde_json::to_value(request).ok()
            }
            EnvironmentError::Build(status) | EnvironmentError::Unsupported(status) => {
                error.data = serde_json::to_value(status).ok()
            }
            _ => {}
        }
        error
    }
}

/// What the daemon resolves environments with.
pub struct Sources<'a> {
    pub approvals: &'a envrc::Approvals,
    pub devshells: &'a flake::DevShells,
    pub fallback: &'a fallback::Fallback,
    pub tools: &'a Tools,
}

/// The project configuration of the repository a workspace belongs to.
#[derive(Clone, Copy, Debug, Default)]
pub struct Project<'a> {
    /// The devShell of the flake, in place of `default`.
    pub shell: Option<&'a str>,
    /// The nixpkgs attribute paths of the generated fallback flake.
    pub packages: &'a [String],
}

/// The files at the root of a workspace that an agent may not edit during
/// a task under ADR 0018.
pub const PROTECTED: [&str; 2] = ["flake.nix", "flake.lock"];

/// Resolves the environment of `workspace` from the first source it uses,
/// in the order of ADR 0018, with the configuration of its `project`.
/// `rebuild` skips the cache of devShells, and `status` receives the status
/// of a devShell while it builds. A devShell comes with what the
/// environment view shows of it. The files of [`PROTECTED`] lose their
/// write bits first.
pub async fn resolve(
    sources: &Sources<'_>,
    workspace: &Workspace,
    project: Project<'_>,
    rebuild: bool,
    status: &(dyn Fn(&EnvironmentStatus) + Sync),
) -> Result<(ResolvedEnvironment, Option<FlakeShell>), EnvironmentError> {
    let root = Path::new(&workspace.path);
    protect(root)?;
    if let Some(environment) = sources.approvals.resolve(sources.tools, workspace).await? {
        return Ok((environment, None));
    }
    let built = sources
        .devshells
        .resolve(sources.tools, workspace, project.shell, rebuild, status)
        .await?;
    if let Some((environment, flake)) = built {
        return Ok((environment, Some(flake)));
    }
    if root.join("devenv.nix").exists() {
        return Err(EnvironmentError::Unsupported(Box::new(EnvironmentStatus {
            task: workspace.task.clone(),
            source: EnvironmentSource::Devenv,
            state: EnvironmentState::Failed,
            shell: "devenv.nix".to_owned(),
            log: Vec::new(),
            error: Some(format!(
                "the workspace at {} has devenv.nix and no .envrc or flake.nix, and devenv environments arrive in M2",
                workspace.path
            )),
        })));
    }
    let (environment, flake) = sources
        .fallback
        .resolve(
            sources.devshells,
            workspace,
            project.packages,
            rebuild,
            status,
        )
        .await?;
    Ok((environment, Some(flake)))
}

/// Clears the write bits of each file of [`PROTECTED`] at `root`, so a
/// write that opens one fails. A symbolic link and a missing file
/// stay as they are.
fn protect(root: &Path) -> Result<(), EnvironmentError> {
    for name in PROTECTED {
        let path = root.join(name);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(EnrollError::State { path, source }.into()),
        };
        let mode = metadata.permissions().mode();
        if metadata.is_file() && mode & 0o222 != 0 {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & !0o222))
                .map_err(|source| EnrollError::State {
                    path: path.clone(),
                    source,
                })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
