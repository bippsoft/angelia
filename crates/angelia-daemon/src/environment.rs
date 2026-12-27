//! The environment of each task, under ADR 0018 and ADR 0061.
//!
//! Before an agent starts, the daemon resolves the environment of its task
//! inside the task workspace. ADR 0018 orders the sources, and each source
//! has its own module that answers `None` when the workspace does not use
//! it, so the next one is tried. This build knows the first source, an
//! approved `.envrc` in [`envrc`].
//!
//! A [`ResolvedEnvironment`] is a change to the daemon's own environment,
//! the variables to set and the ones to remove. Applied to a process, it
//! gives that process the environment a shell of the user has in the same
//! worktree.

use std::collections::{BTreeMap, BTreeSet};

use angelia_protocol::environment::{Environment, EnvironmentSource, EnvrcApprovalRequest};
use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{ErrorObject, error_code};

use crate::enroll::EnrollError;
use crate::repository::Tools;

pub mod envrc;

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
        expect(dead_code, reason = "issue #35 starts agents in the environment")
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

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl EnvironmentError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            EnvironmentError::Unapproved(_) => error_code::ENVRC_UNAPPROVED,
            EnvironmentError::Refused(_) => error_code::ENVIRONMENT_REFUSED,
            EnvironmentError::State(_) => error_code::INTERNAL_ERROR,
        };
        let mut error = ErrorObject::new(code, self.to_string());
        if let EnvironmentError::Unapproved(request) = self {
            error.data = serde_json::to_value(request).ok();
        }
        error
    }
}

/// Resolves the environment of `workspace` from the first source it uses,
/// in the order of ADR 0018.
pub async fn resolve(
    approvals: &envrc::Approvals,
    tools: &Tools,
    workspace: &Workspace,
) -> Result<ResolvedEnvironment, EnvironmentError> {
    if let Some(environment) = approvals.resolve(tools, workspace).await? {
        return Ok(environment);
    }
    Err(EnvironmentError::Refused(format!(
        "the workspace at {} has no .envrc, and this daemon resolves no other source yet",
        workspace.path
    )))
}
