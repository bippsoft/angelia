//! The review comments of each task, under ADR 0075.
//!
//! The drafts of every task live in `reviews.json` in the state directory,
//! mode 0600, written whole on every change, so a client that restarts and
//! a daemon that restarts both read them back. Each task's drafts carry a
//! revision that grows with every change. A save or a submit names the
//! revision it read, and the daemon refuses an older one with
//! `REVIEW_STALE`, whose data is the drafts as they are.
//!
//! A submit renders the drafts and the reviewer's message into one Markdown
//! prompt with [`render`]. The prompt goes to the agent through the session
//! layer of ADR 0070 as the text of a new turn, so the Claude Code and Codex
//! adapters receive the same text. Only once the turn has started are the
//! sent comments removed from the drafts. A turn that fails to start keeps
//! them, and one submit at a time runs for each task.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use angelia_protocol::review::{
    Review, ReviewComment, ReviewSaveParams, ReviewSide, ReviewSubmitParams,
};
use angelia_protocol::task::TaskId;
use angelia_protocol::{ErrorObject, error_code};
use serde::{Deserialize, Serialize};

use crate::enroll::{self, EnrollError};
use crate::repository;

/// The file in the state directory holding the drafts.
pub const FILE: &str = "reviews.json";

/// Why the drafts of a task were not changed or sent.
#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("{0}")]
    Invalid(String),

    #[error(
        "the review of task {} is at revision {}, so read it again",
        .0.task,
        .0.revision
    )]
    Stale(Review),

    #[error("a review of task {0} is being sent already")]
    Busy(TaskId),

    #[error(transparent)]
    State(#[from] EnrollError),
}

impl ReviewError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            ReviewError::Invalid(_) => error_code::INVALID_PARAMS,
            ReviewError::Stale(_) => error_code::REVIEW_STALE,
            ReviewError::Busy(_) => error_code::AGENT_REFUSED,
            ReviewError::State(_) => error_code::INTERNAL_ERROR,
        };
        let mut error = ErrorObject::new(code, self.to_string());
        if let ReviewError::Stale(review) = self {
            error.data = serde_json::to_value(review).ok();
        }
        error
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    reviews: Vec<Review>,
}

/// The drafts of every task and the file that keeps them.
pub struct Reviews {
    state: PathBuf,
    /// Held across each write of the file, so one change cannot replace
    /// another's.
    reviews: tokio::sync::Mutex<Vec<Review>>,
    /// The tasks whose review is being sent.
    sending: Mutex<HashSet<TaskId>>,
}

/// A batch on its way to the agent, which holds the task's one submit until
/// it is dropped.
pub struct Batch<'a> {
    reviews: &'a Reviews,
    task: TaskId,
    comments: Vec<ReviewComment>,
    /// The prompt the batch renders to.
    pub text: String,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.reviews.sending().remove(&self.task);
    }
}

impl Reviews {
    /// Reads the drafts from the state directory. A missing file holds none.
    pub fn load(state: &Path) -> Result<Self, EnrollError> {
        let stored: Stored = repository::read_state(state, FILE)?;
        Ok(Self {
            state: state.to_owned(),
            reviews: tokio::sync::Mutex::new(stored.reviews),
            sending: Mutex::default(),
        })
    }

    fn sending(&self) -> std::sync::MutexGuard<'_, HashSet<TaskId>> {
        self.sending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The drafts of `task`, at revision 0 with none before the first save.
    pub async fn read(&self, task: &TaskId) -> Review {
        current(&self.reviews.lock().await, task)
    }

    /// Replaces the drafts of a task, when they are still at the revision
    /// the params name.
    pub async fn save(&self, params: ReviewSaveParams) -> Result<Review, ReviewError> {
        for comment in &params.comments {
            check(comment)?;
        }
        let mut reviews = self.reviews.lock().await;
        let review = current(&reviews, &params.task);
        if review.revision != params.revision {
            return Err(ReviewError::Stale(review));
        }
        let review = Review {
            task: params.task,
            revision: review.revision + 1,
            comments: params.comments,
        };
        let updated = replaced(&reviews, review.clone());
        self.store(&updated).await?;
        *reviews = updated;
        Ok(review)
    }

    /// Renders the drafts the params name into the prompt of a batch. The
    /// drafts stay until [`Reviews::sent`] removes them.
    pub async fn batch(&self, params: &ReviewSubmitParams) -> Result<Batch<'_>, ReviewError> {
        let review = self.read(&params.task).await;
        if review.revision != params.revision {
            return Err(ReviewError::Stale(review));
        }
        if review.comments.is_empty() {
            return Err(ReviewError::Invalid(format!(
                "the review of task {} holds no comments, so send the message with `turn/start`",
                params.task
            )));
        }
        if !self.sending().insert(params.task.clone()) {
            return Err(ReviewError::Busy(params.task.clone()));
        }
        Ok(Batch {
            reviews: self,
            task: params.task.clone(),
            text: render(params.message.as_deref(), &review.comments),
            comments: review.comments,
        })
    }

    /// Removes the comments of `batch` from the drafts once its turn has
    /// started, and keeps any comment saved since. The turn has started
    /// whatever happens to the file, so a failed write is only logged.
    pub async fn sent(&self, batch: Batch<'_>) -> Review {
        let mut reviews = self.reviews.lock().await;
        let mut review = current(&reviews, &batch.task);
        for sent in &batch.comments {
            if let Some(index) = review.comments.iter().position(|kept| kept == sent) {
                review.comments.remove(index);
            }
        }
        review.revision += 1;
        let updated = replaced(&reviews, review.clone());
        if let Err(error) = self.store(&updated).await {
            eprintln!(
                "Sent the review of task {} but kept it on disk: {error}.",
                batch.task
            );
        }
        *reviews = updated;
        review
    }

    /// Forgets the drafts of an archived task.
    pub async fn archived(&self, task: &TaskId) {
        let mut reviews = self.reviews.lock().await;
        if !reviews.iter().any(|review| review.task == *task) {
            return;
        }
        let updated: Vec<Review> = reviews
            .iter()
            .filter(|review| review.task != *task)
            .cloned()
            .collect();
        match self.store(&updated).await {
            Ok(()) => *reviews = updated,
            Err(error) => eprintln!("Kept the review of archived task {task}: {error}."),
        }
    }

    async fn store(&self, reviews: &[Review]) -> Result<(), EnrollError> {
        let text = serde_json::to_vec_pretty(&Stored {
            reviews: reviews.to_vec(),
        })
        .expect("the drafts serialize");
        enroll::store(&self.state, FILE, text).await
    }
}

fn current(reviews: &[Review], task: &TaskId) -> Review {
    reviews
        .iter()
        .find(|review| review.task == *task)
        .cloned()
        .unwrap_or_else(|| Review {
            task: task.clone(),
            revision: 0,
            comments: Vec::new(),
        })
}

fn replaced(reviews: &[Review], review: Review) -> Vec<Review> {
    let mut updated: Vec<Review> = reviews
        .iter()
        .filter(|kept| kept.task != review.task)
        .cloned()
        .collect();
    updated.push(review);
    updated
}

/// Fails unless `comment` names a path, a range of lines and some text.
fn check(comment: &ReviewComment) -> Result<(), ReviewError> {
    let path = &comment.path;
    if path.is_empty() || path.starts_with('/') || path.chars().any(char::is_control) {
        return Err(ReviewError::Invalid(format!(
            "`{}` is not a path relative to the workspace root without control characters",
            path.escape_debug()
        )));
    }
    if comment.start == 0 || comment.end < comment.start {
        return Err(ReviewError::Invalid(format!(
            "the lines {} to {} of {path} are not a range counted from 1",
            comment.start, comment.end
        )));
    }
    if comment.text.trim().is_empty() {
        return Err(ReviewError::Invalid(format!(
            "the comment on {path} holds no text"
        )));
    }
    Ok(())
}

/// The prompt for `comments` and the reviewer's `message`. The message
/// opens it, a sentence says what the line numbers mean, and each comment
/// follows under a heading naming its file and lines, quoted so its own
/// Markdown stays inside it. The comments are sorted by path, side and
/// line, and comments that compare equal keep their order.
pub fn render(message: Option<&str>, comments: &[ReviewComment]) -> String {
    let mut text = String::new();
    if let Some(message) = message.map(str::trim).filter(|message| !message.is_empty()) {
        text.push_str(message);
        text.push_str("\n\n");
    }
    let count = match comments.len() {
        1 => "a comment".to_owned(),
        n => format!("{n} comments"),
    };
    text.push_str(&format!(
        "The reviewer left {count} on your changes. Each names a path relative to the \
         workspace root and lines of the file as the reviewer read it. Removed lines are \
         lines of the file at the commit the task started from.\n"
    ));
    let mut sorted: Vec<&ReviewComment> = comments.iter().collect();
    sorted.sort_by_key(|comment| {
        let side = match comment.side {
            ReviewSide::Old => 0,
            ReviewSide::New => 1,
        };
        (comment.path.as_str(), side, comment.start, comment.end)
    });
    for comment in sorted {
        let removed = match comment.side {
            ReviewSide::Old => "removed ",
            ReviewSide::New => "",
        };
        let lines = if comment.start == comment.end {
            format!("{removed}line {}", comment.start)
        } else {
            format!("{removed}lines {} to {}", comment.start, comment.end)
        };
        text.push_str(&format!("\n## {}, {lines}\n\n", code(&comment.path)));
        for line in comment.text.trim().lines() {
            text.push('>');
            if !line.is_empty() {
                text.push(' ');
                text.push_str(line);
            }
            text.push('\n');
        }
    }
    text
}

/// `path` as a Markdown code span, fenced by one backtick more than the
/// longest run of backticks in it.
fn code(path: &str) -> String {
    let longest = path.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    if longest == 0 {
        format!("{fence}{path}{fence}")
    } else {
        format!("{fence} {path} {fence}")
    }
}

#[cfg(test)]
mod tests;
