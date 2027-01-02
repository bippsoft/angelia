//! Storage for tasks and their lifecycle under ADR 0054.
//!
//! The coordinator is the source of truth for tasks. A task names its
//! tenant, the daemon that holds its repository, the repository, the agent
//! and the workspace the daemon made, and its state moves only along
//! [`can_move`]. A client makes only the moves [`may_move`] leaves it, and
//! the task's daemon makes every other one. Each backend checks
//! [`may_move`] while it holds the task's row, so two updates of one task
//! never both pass the check against the same state.
//!
//! A move to `landed` carries the landing its daemon reported, and the
//! backend appends the `landed` audit event of ADR 0054 in the transaction
//! that stores the move. A failed append rolls the move back, so the task
//! stays in `landing`.
//!
//! A task keeps the stop of its last landing under ADR 0085. A change that
//! carries a stop must leave the task in `review`, and the next move to
//! `landing` clears it.

use std::fmt;
use std::time::SystemTime;

use angelia_protocol::task::{LandingStopCode, LandingStopped, TaskState};
use async_trait::async_trait;
use uuid::Uuid;

use super::audit::{AuditActor, AuditLanding, AuditSubject, time_from_micros, undecodable};
use super::{DaemonId, StorageError, UserId};

#[cfg(test)]
pub(crate) mod conformance;

/// The coordinator's id for a task, a UUIDv7 generated at creation, so ids
/// sort by creation time. It travels in its hyphenated form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(Uuid);

super::daemon::uuid_id!(TaskId);

/// Whether a task in `from` may move to `to`. This is the one transition
/// table, and every backend calls it before it changes a state.
///
/// | From | To |
/// | --- | --- |
/// | `created` | `preparing`, `failed`, `archived` |
/// | `preparing` | `running`, `failed`, `archived` |
/// | `running` | `waiting`, `review`, `failed`, `archived` |
/// | `waiting` | `running`, `review`, `failed`, `archived` |
/// | `review` | `running`, `landing`, `failed`, `archived` |
/// | `landing` | `review`, `landed`, `failed` |
/// | `landed` | `archived` |
/// | `failed` | `archived` |
/// | `archived` | |
pub fn can_move(from: TaskState, to: TaskState) -> bool {
    use TaskState::{
        Archived, Created, Failed, Landed, Landing, Preparing, Review, Running, Waiting,
    };
    matches!(
        (from, to),
        (Created, Preparing)
            | (Preparing, Running)
            | (Running | Waiting, Review)
            | (Running, Waiting)
            | (Waiting | Review, Running)
            | (Review, Landing)
            | (Landing, Landed | Review)
            | (
                Created | Preparing | Running | Waiting | Review | Landing,
                Failed
            )
            | (
                Created | Preparing | Running | Waiting | Review | Landed | Failed,
                Archived
            )
    )
}

/// Who asks for a change of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mover {
    /// A client, through `task/update`.
    Client,
    /// The task's own daemon, through `task/report`.
    Daemon,
}

/// Whether `by` may move a task from `from` to `to`. The daemon makes every
/// move [`can_move`] allows. A client moves a task from `created` to
/// `preparing` when the preparation of ADR 0068 starts, and archives it from
/// any state the table allows, since an archive is the user's act. Every
/// other move reports what the daemon's agent or landing did, so only the
/// daemon makes it.
pub fn may_move(by: Mover, from: TaskState, to: TaskState) -> bool {
    can_move(from, to)
        && match by {
            Mover::Daemon => true,
            Mover::Client => matches!(
                (from, to),
                (TaskState::Created, TaskState::Preparing) | (_, TaskState::Archived)
            ),
        }
}

/// A stored task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: TaskId,
    /// The tenant of the task's daemon, `default` until M5.
    pub tenant: String,
    pub daemon: DaemonId,
    pub repository: String,
    pub agent: String,
    pub workspace: Option<String>,
    pub state: TaskState,
    /// 1 at creation, and one more after each change.
    pub revision: u64,
    pub created_by: UserId,
    pub created_at: SystemTime,
    pub updated_at: SystemTime,
    /// Why the last landing stopped, until the next move to `landing`.
    pub landing_stopped: Option<LandingStopped>,
}

/// A task about to be created in the `created` state.
#[derive(Debug, Clone, Copy)]
pub struct NewTask<'a> {
    pub tenant: &'a str,
    pub daemon: DaemonId,
    pub repository: &'a str,
    pub agent: &'a str,
    pub created_by: UserId,
    pub now: SystemTime,
}

/// What [`TaskStorage::update_task`] changes. A field left `None` keeps its value.
#[derive(Debug, Clone, Copy)]
pub struct TaskChange<'a> {
    /// Who asks for the change, which decides the moves [`may_move`] allows.
    pub by: Mover,
    pub state: Option<TaskState>,
    pub workspace: Option<&'a str>,
    /// The landing a move to `landed` records. That move needs it, and no
    /// other change takes one.
    pub landing: Option<&'a AuditLanding>,
    /// Why a landing stopped. Only a change that leaves the task in `review`
    /// takes one, and a move to `landing` without one clears the stored one.
    pub stopped: Option<&'a LandingStopped>,
}

impl<'a> TaskChange<'a> {
    /// The landing of a change that passed [`may_move`], or
    /// [`StorageError::InvalidLanding`] when a move to `landed` lacks one or
    /// another change carries one.
    pub(super) fn landing(&self) -> Result<Option<&'a AuditLanding>, StorageError> {
        match (self.state, self.landing) {
            (Some(TaskState::Landed), Some(landing)) => Ok(Some(landing)),
            (Some(TaskState::Landed), None) | (_, Some(_)) => Err(StorageError::InvalidLanding),
            (_, None) => Ok(None),
        }
    }

    /// Applies the stop of a change that passed [`may_move`] to `task`, which
    /// is already in its new state, or fails with
    /// [`StorageError::InvalidLanding`] when that state is not `review`.
    pub(super) fn apply_stop(&self, task: &mut Task) -> Result<(), StorageError> {
        match self.stopped {
            Some(_) if task.state != TaskState::Review => Err(StorageError::InvalidLanding),
            Some(stopped) => {
                task.landing_stopped = Some(stopped.clone());
                Ok(())
            }
            None if self.state == Some(TaskState::Landing) => {
                task.landing_stopped = None;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

/// The actor and subject of the `landed` event of `task`, which its daemon
/// reported.
pub(super) fn landed_event(task: &Task) -> (AuditActor, AuditSubject) {
    (
        AuditActor::Daemon(task.daemon),
        AuditSubject::Task(task.id.to_string()),
    )
}

/// What [`TaskStorage::update_task`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// The change is stored, and this is the task after it.
    Updated(Task),
    /// [`may_move`] does not allow the requested state, so nothing changed.
    Refused { task: Task, to: TaskState },
    /// No task of the tenant has the id.
    Unknown,
}

/// Storage for tasks.
///
/// [`super::Storage`] requires it, so every backend implements it and the
/// shared cases in `conformance` run against each.
#[async_trait]
pub trait TaskStorage: Send + Sync {
    /// Creates a task under a new id in the `created` state at revision 1.
    /// Fails with [`StorageError::UnknownDaemon`] unless `task.daemon` is an
    /// unrevoked daemon of `task.tenant`, and with
    /// [`StorageError::InvalidTask`] when the repository or the agent is empty.
    async fn create_task(&self, task: &NewTask<'_>) -> Result<Task, StorageError>;

    /// The task of `tenant` with the id.
    async fn task(&self, tenant: &str, id: TaskId) -> Result<Option<Task>, StorageError>;

    /// Every task of `tenant` in creation order, which is the order of their ids.
    async fn tasks(&self, tenant: &str) -> Result<Vec<Task>, StorageError>;

    /// Applies `change` to the task of `tenant` with the id, raises its
    /// revision by one and stamps `now`, or a time no earlier than its last
    /// change. A move [`may_move`] does not allow for `change.by` is
    /// refused, which includes a requested state equal to the current one,
    /// since [`can_move`] allows no move from a state to itself. Fails with
    /// [`StorageError::InvalidTask`] when the workspace is empty, and with
    /// [`StorageError::InvalidLanding`] when a move the table allows
    /// disagrees with [`TaskChange::landing`].
    ///
    /// A move to `landed` appends a [`landed`](super::AuditAction::Landed)
    /// event by the task's daemon with the landing, in the same
    /// transaction. When the append fails, the task keeps its earlier state
    /// and revision and the error is returned.
    async fn update_task(
        &self,
        tenant: &str,
        id: TaskId,
        change: &TaskChange<'_>,
        now: SystemTime,
    ) -> Result<UpdateOutcome, StorageError>;
}

/// The task columns in the order of [`TaskRow`].
pub(super) const TASK_COLUMNS: &str = "id, tenant, daemon_id, repository, agent, workspace, \
     state, revision, created_by, created_at, updated_at, landing_stop_code, landing_stop_message";

/// The columns every backend selects for a task, in this order, once the
/// ids are decoded from the backend's representation.
pub(super) type TaskRow = (
    Uuid,
    String,
    Uuid,
    String,
    String,
    Option<String>,
    String,
    i64,
    Uuid,
    i64,
    i64,
    Option<String>,
    Option<String>,
);

pub(super) fn task_from_row(
    (
        id,
        tenant,
        daemon,
        repository,
        agent,
        workspace,
        state,
        revision,
        created_by,
        created_at,
        updated_at,
        stop_code,
        stop_message,
    ): TaskRow,
) -> Result<Task, StorageError> {
    let landing_stopped = match (stop_code, stop_message) {
        (Some(code), Some(message)) => Some(LandingStopped {
            code: LandingStopCode::from_name(&code)
                .ok_or_else(|| undecodable(format!("landing stop code `{code}`")))?,
            message,
        }),
        _ => None,
    };
    Ok(Task {
        id: TaskId(id),
        tenant,
        daemon: DaemonId::from_uuid(daemon),
        repository,
        agent,
        workspace,
        state: TaskState::from_name(&state)
            .ok_or_else(|| undecodable(format!("task state `{state}`")))?,
        revision: u64::try_from(revision)
            .map_err(|_| undecodable(format!("task revision {revision}")))?,
        created_by: UserId::from_uuid(created_by),
        created_at: time_from_micros(created_at),
        updated_at: time_from_micros(updated_at),
        landing_stopped,
    })
}

/// The stored code of the stop `task` keeps, if any.
pub(super) fn stop_code(task: &Task) -> Option<&'static str> {
    task.landing_stopped
        .as_ref()
        .map(|stopped| stopped.code.as_str())
}

/// The stored message of the stop `task` keeps, if any.
pub(super) fn stop_message(task: &Task) -> Option<&str> {
    (task.landing_stopped.as_ref()).map(|stopped| stopped.message.as_str())
}

/// Maps the constraint errors of a task insert or update to the trait's errors.
pub(super) fn task_write_error(error: sqlx::Error) -> StorageError {
    match error.as_database_error() {
        Some(database) if database.is_check_violation() => StorageError::InvalidTask,
        _ => StorageError::Query(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_state_moves_to_itself_or_out_of_archived() {
        for state in TaskState::ALL {
            assert!(!can_move(state, state), "{state:?}");
            assert!(!can_move(TaskState::Archived, state), "{state:?}");
        }
    }

    #[test]
    fn a_client_prepares_and_archives_and_the_daemon_makes_every_move() {
        for from in TaskState::ALL {
            for to in TaskState::ALL {
                assert_eq!(may_move(Mover::Daemon, from, to), can_move(from, to));
                let client = (from == TaskState::Created && to == TaskState::Preparing)
                    || (to == TaskState::Archived && can_move(from, to));
                assert_eq!(
                    may_move(Mover::Client, from, to),
                    client,
                    "{from:?} to {to:?}"
                );
            }
        }
    }

    #[test]
    fn every_state_is_reachable_from_created() {
        let mut reached = vec![TaskState::Created];
        let mut next = 0;
        while let Some(&from) = reached.get(next) {
            for to in TaskState::ALL {
                if can_move(from, to) && !reached.contains(&to) {
                    reached.push(to);
                }
            }
            next += 1;
        }
        assert_eq!(reached.len(), TaskState::ALL.len(), "{reached:?}");
    }

    /// Reads the table in the documentation of [`can_move`] and checks it
    /// against the function, so the two cannot drift apart.
    #[test]
    fn the_documented_table_is_the_function() {
        let mut documented = Vec::new();
        for row in include_str!("task.rs")
            .lines()
            .filter_map(|line| line.trim().strip_prefix("/// | `"))
        {
            let (from, to) = row.split_once(" | ").unwrap();
            let from = TaskState::from_name(from.trim_end_matches('`')).unwrap();
            for to in to.trim_end_matches('|').split(", ") {
                let to = to.trim().trim_matches('`');
                if !to.is_empty() {
                    documented.push((from, TaskState::from_name(to).unwrap()));
                }
            }
        }
        let mut allowed = Vec::new();
        for from in TaskState::ALL {
            for to in TaskState::ALL {
                if can_move(from, to) {
                    allowed.push((from, to));
                }
            }
        }
        assert_eq!(documented, allowed);
    }
}
