//! [`TaskStorage`] for Postgres, on the tables of `0006_tasks.sql`.
//!
//! Ids are `uuid` and times are `bigint` microseconds under ADR 0038. Where
//! SQLite takes its write lock with `BEGIN IMMEDIATE`, an update here locks
//! the task's row with `SELECT ... FOR UPDATE`. A second update of the same
//! task waits on that lock, and under READ COMMITTED it then reads the state
//! the first one left.

use std::time::SystemTime;

use async_trait::async_trait;

use super::PostgresStorage;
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

async fn select_task<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: &str,
    id: TaskId,
    lock: bool,
) -> Result<Option<Task>, StorageError> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = $1 AND tenant = $2{lock}");
    let row = sqlx::query_as::<_, TaskRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_uuid())
        .bind(tenant)
        .fetch_optional(executor)
        .await?;
    row.map(task_from_row).transpose()
}

#[async_trait]
impl TaskStorage for PostgresStorage {
    async fn create_task(&self, task: &NewTask<'_>) -> Result<Task, StorageError> {
        let id = TaskId::generate();
        let now = micros_at_or_after(task.now);
        // The insert selects from `daemons`, so it stores nothing unless the
        // daemon is unrevoked and in the tenant.
        let inserted = sqlx::query(
            "INSERT INTO tasks (id, tenant, daemon_id, repository, agent, state, revision, \
             created_by, created_at, updated_at) \
             SELECT $1, tenant, id, $2, $3, $4, 1, $5, $6, $6 FROM daemons \
             WHERE id = $7 AND tenant = $8 AND revoked_at IS NULL",
        )
        .bind(id.as_uuid())
        .bind(task.repository)
        .bind(task.agent)
        .bind(TaskState::Created.as_str())
        .bind(task.created_by.as_uuid())
        .bind(now)
        .bind(task.daemon.as_uuid())
        .bind(task.tenant)
        .execute(&self.pool)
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
        select_task(&self.pool, tenant, id, false).await
    }

    async fn tasks(&self, tenant: &str) -> Result<Vec<Task>, StorageError> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE tenant = $1 ORDER BY id");
        let rows = sqlx::query_as::<_, TaskRow>(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(task_from_row).collect()
    }

    async fn update_task(
        &self,
        tenant: &str,
        id: TaskId,
        change: &TaskChange<'_>,
        now: SystemTime,
    ) -> Result<UpdateOutcome, StorageError> {
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin().await?;
        let Some(mut task) = select_task(&mut *tx, tenant, id, true).await? else {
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
            "UPDATE tasks SET state = $1, workspace = $2, revision = revision + 1, \
             updated_at = $3, landing_stop_code = $4, landing_stop_message = $5 WHERE id = $6",
        )
        .bind(task.state.as_str())
        .bind(task.workspace.as_deref())
        .bind(updated_at)
        .bind(stop_code(&task))
        .bind(stop_message(&task))
        .bind(id.as_uuid())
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
