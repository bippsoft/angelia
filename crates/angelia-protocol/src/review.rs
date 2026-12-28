//! The review comments of a task, under ADR 0075.
//!
//! A reviewer comments on the lines of the workspace diff of ADR 0063. The
//! daemon keeps the comments of each task as drafts, so a client that
//! restarts reads them back with `review/read`. A client replaces the whole
//! set with `review/save`, naming the `revision` it read, and the daemon
//! refuses a save from an older revision with
//! [`error_code::REVIEW_STALE`](crate::error_code::REVIEW_STALE).
//! `review/submit` renders the drafts and an optional message into one
//! prompt and sends it to the agent of the task as a new turn. None of these
//! name the thread in `routing.thread`, since the task is in the params.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::session::TurnId;
use crate::task::TaskId;

/// The side of a diff a comment's lines are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSide {
    /// Lines of the file as the workspace has it, which are added or
    /// context lines of the hunks.
    #[default]
    New,
    /// Lines of the file at the task base, which are removed lines of the
    /// hunks.
    Old,
}

impl ReviewSide {
    fn is_new(&self) -> bool {
        *self == ReviewSide::New
    }
}

/// One inline comment on a range of lines of one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewComment {
    /// The path relative to the workspace root. For a renamed file it is
    /// the new path on the new side and the old path on the old side.
    pub path: String,
    /// Which side of the diff the lines are on.
    #[serde(default, skip_serializing_if = "ReviewSide::is_new")]
    pub side: ReviewSide,
    /// The first line of the range, counted from 1.
    pub start: u64,
    /// The last line of the range, which is `start` for one line.
    pub end: u64,
    /// The comment as Markdown.
    pub text: String,
}

/// The draft comments of one task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    pub task: TaskId,
    /// Grows by one with every change to the drafts. A task without drafts
    /// is at revision 0.
    pub revision: u64,
    /// The drafts in the order the client saved them.
    pub comments: Vec<ReviewComment>,
}

/// The params of `review/read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewReadParams {
    pub task: TaskId,
}

/// The params of `review/save`, which replace every draft of the task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewSaveParams {
    pub task: TaskId,
    /// The revision the client read the drafts at.
    pub revision: u64,
    pub comments: Vec<ReviewComment>,
}

/// The params of `review/submit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewSubmitParams {
    pub task: TaskId,
    /// The revision of the drafts the reviewer sends, so they send what
    /// they read.
    pub revision: u64,
    /// A message as Markdown that opens the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The agent of the task, as `turn/start` names it, for a task whose
    /// session the daemon does not hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// The result of `review/submit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewSubmitResult {
    /// The turn the prompt started.
    pub turn: TurnId,
    /// The drafts after the sent ones were removed.
    pub review: Review,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_comment_on_the_new_side_leaves_the_side_out() {
        let comment = ReviewComment {
            path: "src/main.rs".into(),
            side: ReviewSide::New,
            start: 3,
            end: 4,
            text: "Rename this.".into(),
        };
        assert_eq!(
            serde_json::to_value(&comment).unwrap(),
            json!({"path": "src/main.rs", "start": 3, "end": 4, "text": "Rename this."})
        );
        let old: ReviewComment = serde_json::from_value(
            json!({"path": "a", "side": "old", "start": 1, "end": 1, "text": "Why?"}),
        )
        .unwrap();
        assert_eq!(old.side, ReviewSide::Old);
        assert!(
            serde_json::from_value::<ReviewSide>(json!("both")).is_err(),
            "the side is a closed value"
        );
    }
}
