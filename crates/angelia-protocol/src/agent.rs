//! Agent processes a daemon supervises, under ADR 0065.
//!
//! The daemon starts the agent of a task inside the task's workspace and
//! environment, and it reports what the process does in two ways. Every
//! client of the tenant receives `agent/status` with an [`AgentStatus`]
//! when the process starts and when it exits. The coordinator receives
//! `task/report` with a [`TaskReport`], which moves the task along the
//! transition table of ADR 0054 once the coordinator has checked that the
//! task belongs to the daemon. A report of `landed` carries a
//! [`TaskLanded`], which the coordinator writes to the audit log with the
//! move, and a report of a landing that stopped carries a
//! [`LandingStopped`], which the coordinator keeps on the task until the
//! next landing starts. When a task is archived, the coordinator
//! sends `task/archived` with a [`TaskArchived`] to its daemon, which stops
//! the agent. None of these concern a thread, so their envelopes leave
//! `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::repository::RepositoryId;
use crate::task::{LandingStopped, TaskId, TaskState};

/// Whether the agent process of a task runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// The process started and has not exited.
    Running,
    /// The process exited.
    Exited,
}

/// Why the daemon stopped an agent process. A process that exited without
/// being asked has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentStop {
    /// The task was archived.
    Archive,
    /// The daemon is shutting down.
    Shutdown,
    /// An adapter starts the agent again, such as with other flags.
    Restart,
}

/// The params of `agent/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentStatus {
    /// The task the agent works on.
    pub task: TaskId,
    /// The binary the daemon runs, such as `claude` or `codex`.
    pub agent: String,
    pub state: AgentState,
    /// The exit status, once the process exited with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// The signal that ended the process, once a signal ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Why the daemon stopped the process, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<AgentStop>,
    /// Up to 40 last lines the process wrote to standard error, once it
    /// exited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
}

/// The params of `task/report`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskReport {
    /// A task of the daemon that sends the report.
    pub task: TaskId,
    /// The state the daemon sees the task in. A state equal to the stored
    /// one changes nothing.
    pub state: TaskState,
    /// What the daemon landed. A report of `landed` needs it, and the
    /// coordinator drops one without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<TaskLanded>,
    /// Why a landing of the task stopped. A report with it names `review`,
    /// and the coordinator keeps it on a task in `landing`, which moves to
    /// `review`, or in `review`, and drops it in any other state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<LandingStopped>,
}

/// A landing the target branch holds, as the daemon of ADR 0076 made it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskLanded {
    /// The registered repository whose remote received the commit.
    pub repository: RepositoryId,
    /// The branch the landing fast-forwarded, as a full ref.
    pub target: String,
    /// The full id of the landed commit.
    pub commit: String,
    /// The fingerprint of the primary key whose signature `gpgv` verified
    /// against the signers file.
    pub signer: String,
}

/// The params of `task/archived`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskArchived {
    /// The task, which is archived and has no later state.
    pub task: TaskId,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_report_of_a_landing_carries_it() {
        let report = TaskReport {
            task: "ta-1".into(),
            state: TaskState::Review,
            landed: None,
            stopped: None,
        };
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            json!({"task": "ta-1", "state": "review"})
        );
        let stopped = TaskReport {
            stopped: Some(LandingStopped {
                code: crate::task::LandingStopCode::ChecksFailed,
                message: "the required checks build failed on the commit".into(),
            }),
            ..report.clone()
        };
        let value = serde_json::to_value(&stopped).unwrap();
        assert_eq!(value["stopped"]["code"], "checks_failed");
        assert_eq!(
            serde_json::from_value::<TaskReport>(value).unwrap(),
            stopped
        );
        let landed = TaskReport {
            state: TaskState::Landed,
            landed: Some(TaskLanded {
                repository: "re-1".into(),
                target: "refs/heads/main".into(),
                commit: "c".repeat(40),
                signer: "F".repeat(40),
            }),
            ..report
        };
        let value = serde_json::to_value(&landed).unwrap();
        assert_eq!(value["landed"]["target"], "refs/heads/main");
        assert_eq!(serde_json::from_value::<TaskReport>(value).unwrap(), landed);
    }

    #[test]
    fn a_running_status_leaves_out_what_only_an_exit_has() {
        let status = AgentStatus {
            task: "ta-1".into(),
            agent: "claude".into(),
            state: AgentState::Running,
            code: None,
            signal: None,
            stopped: None,
            log: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({"task": "ta-1", "agent": "claude", "state": "running"})
        );
        let exited = AgentStatus {
            state: AgentState::Exited,
            signal: Some(15),
            stopped: Some(AgentStop::Shutdown),
            log: vec!["stopping".into()],
            ..status
        };
        assert_eq!(
            serde_json::to_value(&exited).unwrap(),
            json!({"task": "ta-1", "agent": "claude", "state": "exited", "signal": 15, "stopped": "shutdown", "log": ["stopping"]})
        );
    }
}
