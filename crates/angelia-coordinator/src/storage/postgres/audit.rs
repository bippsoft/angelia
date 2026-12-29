//! The audit log on Postgres, in the `audit_events` table of `0002_audit.sql`.
//!
//! `recorded_at` is a `bigint` of microseconds since the Unix epoch, as on
//! SQLite, and the user id in an actor is a `uuid` like `users.id`. Each read
//! names the columns that its actor or subject kind fills, since the table
//! checks keep the others NULL, so every comparison is an equality an index
//! can serve.

use std::net::IpAddr;
use std::ops::Range;
use std::time::SystemTime;

use async_trait::async_trait;
use sqlx::PgExecutor;

use super::PostgresStorage;
use crate::storage::audit::{
    ActorColumns, AuditAction, AuditActor, AuditEvent, AuditEventId, AuditLanding, AuditLog,
    AuditRow, AuditSubject, SubjectColumns, audit_event_from_row, event_daemon, micros_at_or_after,
    now_micros, time_from_micros,
};
use crate::storage::{DaemonId, StorageError};

/// The event columns in the order of [`AuditRow`], followed by `$rest`.
macro_rules! select_events {
    ($rest:literal) => {
        concat!(
            "SELECT id, recorded_at, actor_kind, actor_user_id, actor_rule_id, ",
            "action, subject_kind, subject_id, subject_thread, daemon_id, client_address, ",
            "landing_repository, landing_target, landing_commit, landing_signer ",
            "FROM audit_events ",
            $rest
        )
    };
}

fn decode_all(rows: Vec<AuditRow>) -> Result<Vec<AuditEvent>, StorageError> {
    rows.into_iter().map(audit_event_from_row).collect()
}

/// Appends an event through `executor`, which is the pool or a transaction
/// that the event belongs to under ADR 0045, for a request from `client`
/// when one is known.
pub(super) async fn insert_event<'e>(
    executor: impl PgExecutor<'e>,
    actor: &AuditActor,
    action: AuditAction,
    subject: &AuditSubject,
    client: Option<IpAddr>,
) -> Result<AuditEvent, StorageError> {
    insert_landing_event(executor, actor, action, subject, client, None).await
}

/// Appends an event as [`insert_event`] does, with the landing a `landed`
/// event records.
pub(super) async fn insert_landing_event<'e>(
    executor: impl PgExecutor<'e>,
    actor: &AuditActor,
    action: AuditAction,
    subject: &AuditSubject,
    client: Option<IpAddr>,
    landing: Option<&AuditLanding>,
) -> Result<AuditEvent, StorageError> {
    let recorded_at = now_micros();
    let client = client.map(|address| address.to_canonical());
    let actor_columns = ActorColumns::from(actor);
    let subject_columns = SubjectColumns::from(subject);
    let daemon = event_daemon(actor, subject);
    let (repository, target, commit, signer) = AuditLanding::columns(landing);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO audit_events (recorded_at, actor_kind, actor_user_id, actor_rule_id, \
         action, subject_kind, subject_id, subject_thread, daemon_id, client_address, \
         landing_repository, landing_target, landing_commit, landing_signer) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) RETURNING id",
    )
    .bind(recorded_at)
    .bind(actor_columns.kind)
    .bind(actor_columns.user_id)
    .bind(actor_columns.rule_id)
    .bind(action.as_str())
    .bind(subject_columns.kind)
    .bind(&*subject_columns.id)
    .bind(subject_columns.thread)
    .bind(daemon.map(|daemon| daemon.as_uuid()))
    .bind(client.map(|address| address.to_string()))
    .bind(repository)
    .bind(target)
    .bind(commit)
    .bind(signer)
    .fetch_one(executor)
    .await?;
    Ok(AuditEvent {
        id: AuditEventId(id),
        recorded_at: time_from_micros(recorded_at),
        actor: actor.clone(),
        action,
        subject: subject.clone(),
        daemon,
        client,
        landing: landing.cloned(),
    })
}

#[async_trait]
impl AuditLog for PostgresStorage {
    async fn append_audit_event(
        &self,
        actor: &AuditActor,
        action: AuditAction,
        subject: &AuditSubject,
    ) -> Result<AuditEvent, StorageError> {
        insert_event(&self.pool, actor, action, subject, None).await
    }

    async fn append_client_audit_event(
        &self,
        actor: &AuditActor,
        action: AuditAction,
        subject: &AuditSubject,
        client: IpAddr,
    ) -> Result<AuditEvent, StorageError> {
        insert_event(&self.pool, actor, action, subject, Some(client)).await
    }

    async fn audit_events_between(
        &self,
        range: Range<SystemTime>,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let rows = sqlx::query_as(select_events!(
            "WHERE recorded_at >= $1 AND recorded_at < $2 ORDER BY id"
        ))
        .bind(micros_at_or_after(range.start))
        .bind(micros_at_or_after(range.end))
        .fetch_all(&self.pool)
        .await?;
        decode_all(rows)
    }

    async fn audit_events_for_subject(
        &self,
        subject: &AuditSubject,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let columns = SubjectColumns::from(subject);
        let query = match columns.thread {
            Some(thread) => sqlx::query_as(select_events!(
                "WHERE subject_kind = $1 AND subject_id = $2 AND subject_thread = $3 ORDER BY id"
            ))
            .bind(columns.kind)
            .bind(&*columns.id)
            .bind(thread),
            None => sqlx::query_as(select_events!(
                "WHERE subject_kind = $1 AND subject_id = $2 ORDER BY id"
            ))
            .bind(columns.kind)
            .bind(&*columns.id),
        };
        decode_all(query.fetch_all(&self.pool).await?)
    }

    async fn audit_events_by_actor(
        &self,
        actor: &AuditActor,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let columns = ActorColumns::from(actor);
        // A daemon actor fills only `daemon_id`.
        let daemon = match actor {
            AuditActor::Daemon(daemon) => Some(daemon.as_uuid()),
            _ => None,
        };
        let query = match (columns.user_id, columns.rule_id) {
            (None, _) if daemon.is_some() => sqlx::query_as(select_events!(
                "WHERE actor_kind = $1 AND daemon_id = $2 ORDER BY id"
            ))
            .bind(columns.kind)
            .bind(daemon),
            (Some(user), Some(rule)) => sqlx::query_as(select_events!(
                "WHERE actor_kind = $1 AND actor_user_id = $2 AND actor_rule_id = $3 ORDER BY id"
            ))
            .bind(columns.kind)
            .bind(user)
            .bind(rule),
            (Some(user), None) => sqlx::query_as(select_events!(
                "WHERE actor_kind = $1 AND actor_user_id = $2 ORDER BY id"
            ))
            .bind(columns.kind)
            .bind(user),
            (None, _) => sqlx::query_as(select_events!("WHERE actor_kind = $1 ORDER BY id"))
                .bind(columns.kind),
        };
        decode_all(query.fetch_all(&self.pool).await?)
    }

    async fn audit_events_for_daemon(
        &self,
        daemon: DaemonId,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let rows = sqlx::query_as(select_events!("WHERE daemon_id = $1 ORDER BY id"))
            .bind(daemon.as_uuid())
            .fetch_all(&self.pool)
            .await?;
        decode_all(rows)
    }
}

#[cfg(test)]
impl crate::storage::audit::conformance::RawStatement for PostgresStorage {
    async fn execute_raw(&self, sql: &str) -> Result<u64, sqlx::Error> {
        // The cases pass fixed statements, so the text needs no escaping.
        let sql = sqlx::AssertSqlSafe(sql.to_owned());
        Ok(sqlx::query(sql).execute(&self.pool).await?.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Storage as _;
    use crate::storage::audit::conformance::RawStatement as _;
    use crate::storage::conformance::Fixture as _;
    use crate::storage::postgres::tests::PostgresFixture;

    async fn landed(storage: &PostgresStorage) -> AuditEvent {
        storage
            .append_audit_event(
                &AuditActor::Coordinator,
                AuditAction::Landed,
                &AuditSubject::Task("task-1".to_owned()),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn truncate_and_upsert_cannot_remove_or_overwrite_an_event() {
        let fixture = PostgresFixture::new().await;
        let storage = fixture.open().await;
        let event = landed(&storage).await;

        for sql in [
            "TRUNCATE audit_events".to_owned(),
            "TRUNCATE users CASCADE".to_owned(),
            // An identity column refuses an explicit id unless told otherwise.
            format!(
                "INSERT INTO audit_events (id, recorded_at, actor_kind, action, subject_kind, \
                 subject_id) VALUES ({}, 0, 'coordinator', 'landed', 'task', 'other')",
                event.id.as_i64()
            ),
            format!(
                "INSERT INTO audit_events (id, recorded_at, actor_kind, action, subject_kind, \
                 subject_id) OVERRIDING SYSTEM VALUE \
                 VALUES ({}, 0, 'coordinator', 'landed', 'task', 'other') \
                 ON CONFLICT (id) DO UPDATE SET subject_id = excluded.subject_id",
                event.id.as_i64()
            ),
            "DELETE FROM audit_events WHERE false".to_owned(),
        ] {
            let error = storage.execute_raw(&sql).await.unwrap_err();
            assert!(error.as_database_error().is_some(), "{sql}: {error}");
        }

        let events = storage
            .audit_events_by_actor(&AuditActor::Coordinator)
            .await
            .unwrap();
        assert_eq!(events, vec![event]);
        storage.close().await;
    }

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn recorded_at_is_stored_as_bigint_microseconds() {
        let fixture = PostgresFixture::new().await;
        let storage = fixture.open().await;
        let event = landed(&storage).await;

        let (kind, stored): (String, i64) =
            sqlx::query_as("SELECT pg_typeof(recorded_at)::text, recorded_at FROM audit_events")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(kind, "bigint");
        assert_eq!(time_from_micros(stored), event.recorded_at);
        storage.close().await;
    }
}
