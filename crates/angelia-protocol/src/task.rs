//! Tasks as the coordinator stores them, under ADR 0054.
//!
//! A task names the daemon that holds its repository, the repository, the
//! agent and, once the daemon has made one, the workspace. Its state moves
//! through the lifecycle of `docs/design.md`, and the coordinator refuses
//! any move its transition table does not allow. Every change raises the
//! revision by one, so a client that sees the same task twice keeps the
//! higher revision.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::DaemonId;
use crate::envelope::string_id;

string_id! {
    /// A task, which the coordinator names when it creates it.
    TaskId
}

/// Where a task is in its lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Recorded by the coordinator and not yet taken up by the daemon.
    Created,
    /// The daemon is creating the workspace and building the environment.
    Preparing,
    /// The agent is working.
    Running,
    /// The agent waits on the user, for an approval or an answer.
    Waiting,
    /// The agent stopped and the change waits for the user's review.
    Review,
    /// A landing is in progress, from signing to the fast-forward push.
    Landing,
    /// The signed commit reached its target branch.
    Landed,
    /// The task cannot continue.
    Failed,
    /// The user put the task away. No state follows it.
    Archived,
}

impl TaskState {
    /// Every state, in lifecycle order.
    pub const ALL: [TaskState; 9] = [
        TaskState::Created,
        TaskState::Preparing,
        TaskState::Running,
        TaskState::Waiting,
        TaskState::Review,
        TaskState::Landing,
        TaskState::Landed,
        TaskState::Failed,
        TaskState::Archived,
    ];

    /// The name on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskState::Created => "created",
            TaskState::Preparing => "preparing",
            TaskState::Running => "running",
            TaskState::Waiting => "waiting",
            TaskState::Review => "review",
            TaskState::Landing => "landing",
            TaskState::Landed => "landed",
            TaskState::Failed => "failed",
            TaskState::Archived => "archived",
        }
    }

    /// The state named `name`, or `None` for a name this build does not know.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

/// One task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Task {
    pub id: TaskId,
    /// The daemon that holds the repository.
    pub daemon: DaemonId,
    /// The repository on that daemon.
    pub repository: String,
    /// The agent the daemon runs for the task.
    pub agent: String,
    /// The workspace the daemon made, absent until it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub state: TaskState,
    /// 1 when the task is created, and one more after each change.
    pub revision: u64,
    /// When the coordinator created the task, in milliseconds since the Unix epoch.
    pub created_at: u64,
    /// When the task last changed, in milliseconds since the Unix epoch.
    pub updated_at: u64,
    /// Why the last landing stopped, kept until the next landing starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_stopped: Option<LandingStopped>,
}

/// Why a landing stopped before its target held the signed commit, under
/// ADR 0085.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LandingStopCode {
    /// The target no longer held the parent the signer saw.
    TargetMoved,
    /// A required check failed on the commit.
    ChecksFailed,
    /// The required checks did not pass in time.
    ChecksTimedOut,
    /// The remote refused a push of the commit.
    PushRefused,
    /// The answer to the signing request failed the daemon's judgment, such
    /// as a signature that did not verify.
    SignatureRejected,
    /// The signer declined the signing request.
    SigningDeclined,
    /// The remote is on GitHub and the daemon has no GitHub token.
    NoForge,
    /// A call to the forge failed.
    ForgeFailed,
    /// Any other failure on the daemon, such as a local command.
    Failed,
}

impl LandingStopCode {
    /// Every code, in the order above.
    pub const ALL: [LandingStopCode; 9] = [
        LandingStopCode::TargetMoved,
        LandingStopCode::ChecksFailed,
        LandingStopCode::ChecksTimedOut,
        LandingStopCode::PushRefused,
        LandingStopCode::SignatureRejected,
        LandingStopCode::SigningDeclined,
        LandingStopCode::NoForge,
        LandingStopCode::ForgeFailed,
        LandingStopCode::Failed,
    ];

    /// The name on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            LandingStopCode::TargetMoved => "target_moved",
            LandingStopCode::ChecksFailed => "checks_failed",
            LandingStopCode::ChecksTimedOut => "checks_timed_out",
            LandingStopCode::PushRefused => "push_refused",
            LandingStopCode::SignatureRejected => "signature_rejected",
            LandingStopCode::SigningDeclined => "signing_declined",
            LandingStopCode::NoForge => "no_forge",
            LandingStopCode::ForgeFailed => "forge_failed",
            LandingStopCode::Failed => "failed",
        }
    }

    /// The code named `name`, or `None` for a name this build does not know.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == name)
    }
}

/// A landing that stopped, with its stable code and the daemon's message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingStopped {
    pub code: LandingStopCode,
    /// What the daemon saw, for a person to read. It is never empty.
    pub message: String,
}

/// The params of `task/create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskCreateParams {
    /// An enrolled daemon of the session's tenant that is not revoked.
    pub daemon: DaemonId,
    /// The repository on that daemon. It must not be empty.
    pub repository: String,
    /// The agent to run. It must not be empty.
    pub agent: String,
}

/// The params of `task/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListParams {
    /// Also send `task/changed` to this connection for every later change of
    /// a task in the tenant, until the connection closes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subscribe: bool,
}

/// The result of `task/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListResult {
    /// Every task of the tenant, oldest first.
    pub tasks: Vec<Task>,
}

/// The params of `task/update`. It names a new state, a workspace or both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskUpdateParams {
    pub task: TaskId,
    /// The state to move to, which the transition table must allow from the
    /// current one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TaskState>,
    /// The workspace to record. It must not be empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// The params of `task/changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskChanged {
    /// The task as it is after the change.
    pub task: Task,
}

/// The `data` member of a [`TASK_TRANSITION_REFUSED`] error.
///
/// [`TASK_TRANSITION_REFUSED`]: crate::error_code::TASK_TRANSITION_REFUSED
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskTransitionRefused {
    /// The task's current state.
    pub from: TaskState,
    /// The state the request asked for.
    pub to: TaskState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_match_their_serialization() {
        for state in TaskState::ALL {
            assert_eq!(
                serde_json::to_value(state).unwrap(),
                serde_json::Value::from(state.as_str())
            );
            assert_eq!(TaskState::from_name(state.as_str()), Some(state));
        }
        assert_eq!(TaskState::from_name("paused"), None);
    }

    #[test]
    fn stop_codes_match_their_serialization() {
        for code in LandingStopCode::ALL {
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::from(code.as_str())
            );
            assert_eq!(LandingStopCode::from_name(code.as_str()), Some(code));
        }
        assert_eq!(LandingStopCode::from_name("moved"), None);
    }

    #[test]
    fn a_task_names_its_stopped_landing_only_when_it_has_one() {
        let task = Task {
            id: "ta-1".into(),
            daemon: "d-1".into(),
            repository: "angelia".into(),
            agent: "claude".into(),
            workspace: None,
            state: TaskState::Review,
            revision: 4,
            created_at: 1,
            updated_at: 2,
            landing_stopped: None,
        };
        let value = serde_json::to_value(&task).unwrap();
        assert!(value.get("landing_stopped").is_none(), "{value}");
        let stopped = Task {
            landing_stopped: Some(LandingStopped {
                code: LandingStopCode::TargetMoved,
                message: "the target moved".into(),
            }),
            ..task
        };
        let value = serde_json::to_value(&stopped).unwrap();
        assert_eq!(
            value["landing_stopped"],
            serde_json::json!({"code": "target_moved", "message": "the target moved"})
        );
        assert_eq!(serde_json::from_value::<Task>(value).unwrap(), stopped);
    }

    #[test]
    fn list_params_default_to_no_subscription() {
        let params: TaskListParams = serde_json::from_str("{}").unwrap();
        assert!(!params.subscribe);
        assert_eq!(serde_json::to_string(&params).unwrap(), "{}");
    }
}
