//! Agent processes a daemon supervises, under ADR 0065.
//!
//! The daemon starts the agent of a task inside the task's workspace and
//! environment, and it reports what the process does in two ways. Every
//! client of the tenant receives `agent/status` with an [`AgentStatus`]
//! when the process starts and when it exits. The coordinator receives
//! `task/report` with a [`TaskReport`], which moves the task along the
//! transition table of ADR 0054 once the coordinator has checked that the
//! task belongs to the daemon. When a task is archived, the coordinator
//! sends `task/archived` with a [`TaskArchived`] to its daemon, which stops
//! the agent. None of these concern a thread, so their envelopes leave
//! `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::task::{TaskId, TaskState};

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
