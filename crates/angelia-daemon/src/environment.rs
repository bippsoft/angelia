//! The environment of each task, under ADR 0018, ADR 0061 and ADR 0062.
//!
//! Before an agent starts, the daemon resolves the environment of its task
//! inside the task workspace. ADR 0018 orders the sources, and each source
//! has its own module that answers `None` when the workspace does not use
//! it, so the next one is tried. This build knows the first two sources, an
//! approved `.envrc` in [`envrc`] and the flake devShell in [`flake`].
//!
//! A [`ResolvedEnvironment`] is a change to the daemon's own environment,
//! the variables to set and the ones to remove. Applied to a process, it
//! gives that process the environment a shell of the user has in the same
//! worktree.

use std::collections::{BTreeMap, BTreeSet};

use angelia_protocol::environment::{
    Environment, EnvironmentSource, EnvironmentStatus, EnvrcApprovalRequest, FlakeShell,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{ErrorObject, error_code};

use crate::enroll::EnrollError;
use crate::repository::Tools;

pub mod envrc;
pub mod flake;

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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the adapters of issues #36 and #39 start agents in the environment"
        )
    )]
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

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl EnvironmentError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            EnvironmentError::Unapproved(_) => error_code::ENVRC_UNAPPROVED,
            EnvironmentError::Refused(_) | EnvironmentError::Build(_) => {
                error_code::ENVIRONMENT_REFUSED
            }
            EnvironmentError::State(_) => error_code::INTERNAL_ERROR,
        };
        let mut error = ErrorObject::new(code, self.to_string());
        match self {
            EnvironmentError::Unapproved(request) => {
                error.data = serde_json::to_value(request).ok()
            }
            EnvironmentError::Build(status) => error.data = serde_json::to_value(status).ok(),
            _ => {}
        }
        error
    }
}

/// What the daemon resolves environments with.
pub struct Sources<'a> {
    pub approvals: &'a envrc::Approvals,
    pub devshells: &'a flake::DevShells,
    pub tools: &'a Tools,
}

/// Resolves the environment of `workspace` from the first source it uses,
/// in the order of ADR 0018. `shell` names the devShell of the repository,
/// `rebuild` skips the cache of devShells, and `status` receives the status
/// of a devShell while it builds. A devShell comes with what the
/// environment view shows of it.
pub async fn resolve(
    sources: &Sources<'_>,
    workspace: &Workspace,
    shell: Option<&str>,
    rebuild: bool,
    status: &(dyn Fn(&EnvironmentStatus) + Sync),
) -> Result<(ResolvedEnvironment, Option<FlakeShell>), EnvironmentError> {
    if let Some(environment) = sources.approvals.resolve(sources.tools, workspace).await? {
        return Ok((environment, None));
    }
    let built = sources
        .devshells
        .resolve(sources.tools, workspace, shell, rebuild, status)
        .await?;
    if let Some((environment, flake)) = built {
        return Ok((environment, Some(flake)));
    }
    Err(EnvironmentError::Refused(format!(
        "the workspace at {} has no .envrc and no flake.nix, and this daemon resolves no other source yet",
        workspace.path
    )))
}
