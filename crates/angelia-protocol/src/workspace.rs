//! The workspaces a daemon makes for tasks, under ADR 0017 and ADR 0057.
//!
//! A client asks the daemon to create a workspace for a task in one of its
//! registered repositories, and the daemon answers with the [`Workspace`] it
//! made. The workspace records its base, the commit it started from, so the
//! review diff and the landing of ADR 0020 compare against the same commit.
//! `workspace/diff` of ADR 0063 pages through that diff for review. These
//! methods concern no thread, so their envelopes leave `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::repository::{RepositoryId, Vcs};
use crate::session::FileChangeKind;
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

/// The params of `workspace/diff`, which diffs a workspace against its base
/// under ADR 0063.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDiffParams {
    pub task: TaskId,
    /// The tree an earlier page named, so every page of one review diffs
    /// the same tree. Without it the daemon snapshots the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    /// The index of the first file of the page in the sorted list of
    /// changed files.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u64,
    /// The most files the page holds. The daemon takes 100 when it is left
    /// out, and a value outside 1 to 200 counts as the nearer bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Which whitespace changes the hunks and the line counts leave out.
    #[serde(default, skip_serializing_if = "Whitespace::is_show")]
    pub whitespace: Whitespace,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Which whitespace changes a workspace diff leaves out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Whitespace {
    /// Every change shows.
    #[default]
    Show,
    /// A change in the amount of whitespace is left out, as `git diff -b`
    /// does.
    IgnoreAmount,
    /// Every change of whitespace is left out, as `git diff -w` does.
    IgnoreAll,
}

impl Whitespace {
    fn is_show(&self) -> bool {
        *self == Whitespace::Show
    }
}

/// One page of the diff of a workspace against its base. The totals cover
/// every changed file, and `changes` holds the files of the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDiff {
    pub task: TaskId,
    /// The full hexadecimal id of the commit the workspace started from.
    pub base: String,
    /// The full hexadecimal id of the git tree the diff compares the base
    /// with. Landing commits this tree, and a later page names it.
    pub tree: String,
    /// The number of changed files.
    pub files: u64,
    /// The lines added across every file.
    pub added: u64,
    /// The lines removed across every file.
    pub removed: u64,
    /// The files of this page, sorted by path.
    pub changes: Vec<WorkspaceFileChange>,
    /// The `offset` of the next page, left out on the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
}

/// A change to one file in a [`WorkspaceDiff`]. Its first four members have
/// the names and meaning of a `FileChange` in a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileChange {
    /// The path relative to the workspace root, before a rename.
    pub path: String,
    /// Whether the file is added, deleted or updated.
    pub change: FileChangeKind,
    /// The path after a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_path: Option<String>,
    /// The unified diff from its first hunk header, empty for a binary
    /// file, an omitted file or a change without hunks.
    pub diff: String,
    /// The lines added, zero for a binary file.
    pub added: u64,
    /// The lines removed, zero for a binary file.
    pub removed: u64,
    /// The file is binary, so the diff holds no hunks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
    /// The file is updated and every line it changes differs only in
    /// whitespace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whitespace_only: bool,
    /// The diff of the file is too large for one page, so it is left out
    /// and only the counts are given.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn diff_params_leave_out_their_defaults() {
        let params = WorkspaceDiffParams {
            task: "ta-1".into(),
            tree: None,
            offset: 0,
            limit: None,
            whitespace: Whitespace::Show,
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({"task": "ta-1"})
        );
        let read: WorkspaceDiffParams = serde_json::from_value(
            json!({"task": "ta-1", "offset": 100, "whitespace": "ignore_all"}),
        )
        .unwrap();
        assert_eq!(read.offset, 100);
        assert_eq!(read.whitespace, Whitespace::IgnoreAll);
        assert!(serde_json::from_value::<Whitespace>(json!("ignore_eol")).is_err());
    }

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
