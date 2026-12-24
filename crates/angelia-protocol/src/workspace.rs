//! The workspaces a daemon makes for tasks, under ADR 0017 and ADR 0057.
//!
//! A client asks the daemon to create a workspace for a task in one of its
//! registered repositories, and the daemon answers with the [`Workspace`] it
//! made. The workspace records its base, the commit it started from, so the
//! review diff and the landing of ADR 0020 compare against the same commit.
//! These methods concern no thread, so their envelopes leave
//! `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::repository::{RepositoryId, Vcs};
use crate::task::TaskId;

/// The workspace of one task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Workspace {
    /// The task the workspace belongs to. A task has at most one.
    pub task: TaskId,
    /// The registered repository the workspace belongs to.
    pub repository: RepositoryId,
    /// The version control the workspace was made with.
    pub vcs: Vcs,
    /// The absolute path of the workspace on the daemon host.
    pub path: String,
    /// The full hexadecimal id of the git commit the workspace started from.
    pub base: String,
}

/// The params of `workspace/create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCreateParams {
    /// The task, whose id names the workspace. It holds only ASCII letters,
    /// digits and `-`, starts with a letter or digit, and has at most 64
    /// characters.
    pub task: TaskId,
    /// A repository registered on the daemon.
    pub repository: RepositoryId,
}

/// The params of `workspace/remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceRemoveParams {
    pub task: TaskId,
    /// Remove the workspace even though it holds changes since its base.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}

/// The result of `workspace/remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceRemoveResult {
    /// False when the task had no workspace, so a repeated removal succeeds.
    pub removed: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn remove_params_leave_out_a_false_force() {
        let params = WorkspaceRemoveParams {
            task: "ta-1".into(),
            force: false,
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({"task": "ta-1"})
        );
        let forced: WorkspaceRemoveParams =
            serde_json::from_value(json!({"task": "ta-1", "force": true})).unwrap();
        assert!(forced.force);
    }
}
