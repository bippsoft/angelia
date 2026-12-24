//! The forge abstraction of ADR 0023, in the shape ADR 0052 gives it.
//!
//! The landing flow of ADR 0020 opens a pull request from `angelia/<task>`,
//! reads the rules of the target branch, waits until the required checks
//! pass on the signed SHA, and then confirms the pull request was merged.
//! [`Forge`] carries those operations in terms no single forge owns, and
//! [`github`] maps them to the GitHub REST API. Pushing is not here, since
//! the daemon pushes with the pinned `git` under ADR 0020.

pub mod github;

use async_trait::async_trait;

/// The prefix of every branch a landing pushes to, under ADR 0020.
pub const TASK_BRANCH_PREFIX: &str = "angelia/";

/// A repository on a forge, named by its path such as `bippsoft/angelia`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub path: String,
}

/// The branch `angelia/<task>` a landing opens its pull request from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBranch(String);

impl TaskBranch {
    /// The branch of task `task`, which must be 1 to 64 ASCII letters,
    /// digits, `-` or `_`, so the branch is a valid ref on every forge.
    pub fn new(task: &str) -> Result<Self, ForgeError> {
        let valid = (1..=64).contains(&task.len())
            && task
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if valid {
            Ok(Self(format!("{TASK_BRANCH_PREFIX}{task}")))
        } else {
            Err(ForgeError::TaskId)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A pull request to open from a task branch into `base`.
#[derive(Debug, Clone)]
pub struct NewPullRequest {
    pub head: TaskBranch,
    pub base: String,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    /// Where a person opens the pull request in a browser.
    pub url: String,
    pub head_sha: String,
    pub state: PullRequestState,
}

/// A check the target branch requires before it accepts a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredCheck {
    pub name: String,
    /// The forge's id of the app that must report the check, when the rule
    /// names one. A check of the same name from another app does not count.
    pub app_id: Option<u64>,
}

/// The rules of a branch that bear on a signed fast-forward to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchRules {
    pub required_checks: Vec<RequiredCheck>,
    /// A direct push is refused unless the pusher may bypass the rule.
    pub requires_pull_request: bool,
    pub requires_signatures: bool,
    pub requires_linear_history: bool,
}

/// The state of one required check on one commit. The order is the
/// precedence among several reports of one check, so a failure wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckState {
    /// Nothing has reported the check yet.
    Missing,
    Passed,
    Pending,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub check: RequiredCheck,
    pub state: CheckState,
}

/// Whether a landing may fast-forward, judged from every required check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every required check passed, which includes having none.
    Passed,
    /// Some check has not finished or not yet reported, and none failed.
    Waiting,
    Failed,
}

pub fn verdict(results: &[CheckResult]) -> Verdict {
    let any = |state| results.iter().any(|result| result.state == state);
    if any(CheckState::Failed) {
        Verdict::Failed
    } else if any(CheckState::Pending) || any(CheckState::Missing) {
        Verdict::Waiting
    } else {
        Verdict::Passed
    }
}

/// Errors from a forge. None of them carries a credential.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("a task id must be 1 to 64 ASCII letters, digits, `-` or `_`")]
    TaskId,

    #[error("the repository path {0:?} does not name an owner and a repository")]
    Repository(String),

    #[error("{0:?} is not a full hex SHA-1 or SHA-256 commit id")]
    Sha(String),

    #[error("{0}")]
    Config(String),

    #[error("cannot reach the forge: {0}")]
    Unreachable(String),

    #[error("the forge refused the credential with HTTP {status}: {message}")]
    Refused { status: u16, message: String },

    #[error("the forge is limiting the rate of requests, HTTP {0}")]
    RateLimited(u16),

    #[error("the forge answered HTTP {status}: {message}")]
    Unexpected { status: u16, message: String },

    #[error("the forge answered with a body this client cannot read: {0}")]
    Body(String),
}

impl ForgeError {
    /// Whether a later attempt can succeed without the operator.
    pub fn is_transient(&self) -> bool {
        match self {
            ForgeError::Unreachable(_) | ForgeError::RateLimited(_) => true,
            ForgeError::Unexpected { status, .. } => *status >= 500,
            _ => false,
        }
    }
}

/// Refuses anything but a full SHA-1 or SHA-256 commit id, so a branch name
/// cannot stand in for the signed commit.
pub fn check_sha(sha: &str) -> Result<(), ForgeError> {
    let hex = sha
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if hex && matches!(sha.len(), 40 | 64) {
        Ok(())
    } else {
        Err(ForgeError::Sha(sha.to_owned()))
    }
}

/// What the landing flow needs from a forge.
#[async_trait]
pub trait Forge: Send + Sync {
    /// Opens a pull request, or returns the open one from the same head into
    /// the same base, so a resumed landing does not fail on its own earlier
    /// attempt.
    async fn open_pull_request(
        &self,
        repo: &Repository,
        request: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError>;

    async fn pull_request(&self, repo: &Repository, number: u64)
    -> Result<PullRequest, ForgeError>;

    /// The rules in force on `branch`.
    async fn branch_rules(
        &self,
        repo: &Repository,
        branch: &str,
    ) -> Result<BranchRules, ForgeError>;

    /// The state of each of `required` on commit `sha`, in the same order.
    async fn checks(
        &self,
        repo: &Repository,
        sha: &str,
        required: &[RequiredCheck],
    ) -> Result<Vec<CheckResult>, ForgeError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_branch_is_angelia_slash_the_task() {
        let branch = TaskBranch::new("0193f2c4-7b1e-7d3a").unwrap();
        assert_eq!(branch.as_str(), "angelia/0193f2c4-7b1e-7d3a");
        let long = "a".repeat(65);
        for bad in ["", "a/b", "a b", "..", "a~1", long.as_str()] {
            assert!(TaskBranch::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_failure_wins_and_a_missing_check_waits() {
        let result = |state| CheckResult {
            check: RequiredCheck {
                name: "build".to_owned(),
                app_id: None,
            },
            state,
        };
        assert_eq!(verdict(&[]), Verdict::Passed);
        assert_eq!(verdict(&[result(CheckState::Passed)]), Verdict::Passed);
        let waiting = [result(CheckState::Passed), result(CheckState::Missing)];
        assert_eq!(verdict(&waiting), Verdict::Waiting);
        let failed = [result(CheckState::Pending), result(CheckState::Failed)];
        assert_eq!(verdict(&failed), Verdict::Failed);
    }

    #[test]
    fn only_a_full_commit_id_is_a_sha() {
        assert!(check_sha(&"a".repeat(40)).is_ok());
        assert!(check_sha(&"0".repeat(64)).is_ok());
        for bad in ["main", "abc123", &"A".repeat(40), &"g".repeat(40)] {
            assert!(check_sha(bad).is_err(), "{bad}");
        }
    }
}
