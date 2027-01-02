//! [`TaskStorage`] for SQLite, on the tables of `0006_tasks.sql`.
//!
//! Ids are hyphenated `TEXT` and times are `INTEGER` microseconds under
//! ADR 0038. An update runs under `BEGIN IMMEDIATE`, which takes the write
//! lock before it reads the task, so a second update of the same task checks
//! its transition against the state the first one left.
//!
//! Creation and the moves to `landing` and `landed` commit on the durable
//! connection of ADR 0056, as ADR 0054 lists. The daemon acts on a created
//! task and on a landing, and `landed` records a push the remote accepted,
//! so a repeated request cannot repair a lost commit. Every other move and a
//! workspace change run at `NORMAL`, since the daemon or the user repeats them.

use std::time::SystemTime;

use async_trait::async_trait;
use sqlx::Connection as _;
use uuid::fmt::Hyphenated;

use super::SqliteStorage;
use super::audit::insert_landing_event;
use crate::storage::audit::AuditAction;
use crate::storage::audit::{micros_at_or_after, time_from_micros};
use crate::storage::task::{
    TASK_COLUMNS, TaskRow, landed_event, stop_code, stop_message, task_from_row, task_write_error,
};
use crate::storage::{
    NewTask, StorageError, Task, TaskChange, TaskId, TaskStorage, UpdateOutcome, may_move,
};
use angelia_protocol::task::TaskState;

/// A task row as SQLite returns it.
type SqliteTaskRow = (
    Hyphenated,
    String,
    Hyphenated,
    String,
    String,
    Option<String>,
    String,
    i64,
    Hyphenated,
    i64,
    i64,
    Option<String>,
    Option<String>,
);

fn decode(row: SqliteTaskRow) -> Result<Task, StorageError> {
    let (
        id,
        tenant,
        daemon,
        repository,
        agent,
        workspace,
        state,
        revision,
        by,
        created,
        updated,
        stop_code,
        stop_message,
    ) = row;
    let row: TaskRow = (
        id.into_uuid(),
        tenant,
        daemon.into_uuid(),
        repository,
        agent,
        workspace,
        state,
        revision,
        by.into_uuid(),
        created,
        updated,
        stop_code,
        stop_message,
    );
    task_from_row(row)
}

async fn select_task<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    tenant: &str,
    id: TaskId,
) -> Result<Option<Task>, StorageError> {
    let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ? AND tenant = ?");
    let row = sqlx::query_as::<_, SqliteTaskRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_uuid().hyphenated())
        .bind(tenant)
        .fetch_optional(executor)
        .await?;
    row.map(decode).transpose()
}

/// Whether `change` commits on the durable connection, which ADR 0054 asks
/// of a move to `landing` or `landed`.
fn durable(change: &TaskChange<'_>) -> bool {
    matches!(change.state, Some(TaskState::Landing | TaskState::Landed))
}

#[async_trait]
impl TaskStorage for SqliteStorage {
    async fn create_task(&self, task: &NewTask<'_>) -> Result<Task, StorageError> {
        let id = TaskId::generate();
        let now = micros_at_or_after(task.now);
        let mut connection = self.durable_connection().await?;
        // The insert selects from `daemons`, so it stores nothing unless the
        // daemon is unrevoked and in the tenant.
        let inserted = sqlx::query(
            "INSERT INTO tasks (id, tenant, daemon_id, repository, agent, state, revision, \
             created_by, created_at, updated_at) \
             SELECT ?, tenant, id, ?, ?, ?, 1, ?, ?, ? FROM daemons \
             WHERE id = ? AND tenant = ? AND revoked_at IS NULL",
        )
        .bind(id.as_uuid().hyphenated())
        .bind(task.repository)
        .bind(task.agent)
        .bind(TaskState::Created.as_str())
        .bind(task.created_by.as_uuid().hyphenated())
        .bind(now)
        .bind(now)
        .bind(task.daemon.as_uuid().hyphenated())
        .bind(task.tenant)
        .execute(&mut *connection)
        .await
        .map_err(task_write_error)?;
        if inserted.rows_affected() == 0 {
            return Err(StorageError::UnknownDaemon);
        }
        Ok(Task {
            id,
            tenant: task.tenant.to_owned(),
            daemon: task.daemon,
            repository: task.repository.to_owned(),
            agent: task.agent.to_owned(),
            workspace: None,
            state: TaskState::Created,
            revision: 1,
            created_by: task.created_by,
            created_at: time_from_micros(now),
            updated_at: time_from_micros(now),
            landing_stopped: None,
        })
    }

    async fn task(&self, tenant: &str, id: TaskId) -> Result<Option<Task>, StorageError> {
        select_task(&self.pool, tenant, id).await
    }

    async fn tasks(&self, tenant: &str) -> Result<Vec<Task>, StorageError> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE tenant = ? ORDER BY id");
        let rows = sqlx::query_as::<_, SqliteTaskRow>(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(decode).collect()
    }

    async fn update_task(
        &self,
        tenant: &str,
        id: TaskId,
        change: &TaskChange<'_>,
        now: SystemTime,
    ) -> Result<UpdateOutcome, StorageError> {
        let mut connection = if durable(change) {
            self.durable_connection().await?
        } else {
            self.pool.acquire().await?
        };
        // Dropping the transaction without a commit rolls it back.
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let Some(mut task) = select_task(&mut *tx, tenant, id).await? else {
            return Ok(UpdateOutcome::Unknown);
        };
        if let Some(to) = change.state {
            if !may_move(change.by, task.state, to) {
                return Ok(UpdateOutcome::Refused { task, to });
            }
            task.state = to;
        }
        let landing = change.landing()?;
        change.apply_stop(&mut task)?;
        if let Some(workspace) = change.workspace {
            task.workspace = Some(workspace.to_owned());
        }
        task.revision += 1;
        // A clock that stepped back still keeps the last change's time.
        let updated_at = micros_at_or_after(now).max(micros_at_or_after(task.updated_at));
        task.updated_at = time_from_micros(updated_at);
        sqlx::query(
            "UPDATE tasks SET state = ?, workspace = ?, revision = revision + 1, updated_at = ?, \
             landing_stop_code = ?, landing_stop_message = ? WHERE id = ?",
        )
        .bind(task.state.as_str())
        .bind(task.workspace.as_deref())
        .bind(updated_at)
        .bind(stop_code(&task))
        .bind(stop_message(&task))
        .bind(id.as_uuid().hyphenated())
        .execute(&mut *tx)
        .await
        .map_err(task_write_error)?;
        if let Some(landing) = landing {
            // A failed append drops the transaction, which undoes the move.
            let (actor, subject) = landed_event(&task);
            insert_landing_event(
                &mut *tx,
                &actor,
                AuditAction::Landed,
                &subject,
                None,
                Some(landing),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(UpdateOutcome::Updated(task))
    }
}
