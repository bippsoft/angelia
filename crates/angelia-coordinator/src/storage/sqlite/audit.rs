//! The audit log on SQLite, in the `audit_events` table of `0002_audit.sql`.
//!
//! `recorded_at` is an `INTEGER` of microseconds since the Unix epoch, and the
//! user id in an actor is hyphenated `TEXT` like `users.id`. Optional columns
//! are compared with `IS`, which treats two NULLs as equal. `daemon_id` is
//! hyphenated `TEXT` like `daemons.id`, and `client_address` is the text an
//! `IpAddr` displays as.

use std::net::IpAddr;
use std::ops::Range;
use std::time::SystemTime;

use async_trait::async_trait;
use sqlx::SqliteExecutor;
use uuid::fmt::Hyphenated;

use super::SqliteStorage;
use crate::storage::audit::{
    ActorColumns, AuditAction, AuditActor, AuditEvent, AuditEventId, AuditLanding, AuditLog,
    AuditRow, AuditSubject, SubjectColumns, audit_event_from_row, event_daemon, micros_at_or_after,
    now_micros, time_from_micros,
};
use crate::storage::{DaemonId, StorageError};

/// An event row as SQLite returns it.
type SqliteAuditRow = (
    i64,
    i64,
    String,
    Option<Hyphenated>,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<Hyphenated>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// The event columns in the order of [`SqliteAuditRow`], followed by `$rest`.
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

fn decode(
    (
        id,
        recorded_at,
        actor_kind,
        user_id,
        rule_id,
        action,
        subject_kind,
        subject_id,
        thread,
        daemon,
        client,
        landing_repository,
        landing_target,
        landing_commit,
        landing_signer,
    ): SqliteAuditRow,
) -> Result<AuditEvent, StorageError> {
    let row: AuditRow = (
        id,
        recorded_at,
        actor_kind,
        user_id.map(Hyphenated::into_uuid),
        rule_id,
        action,
        subject_kind,
        subject_id,
        thread,
        daemon.map(Hyphenated::into_uuid),
        client,
        landing_repository,
        landing_target,
        landing_commit,
        landing_signer,
    );
    audit_event_from_row(row)
}

fn decode_all(rows: Vec<SqliteAuditRow>) -> Result<Vec<AuditEvent>, StorageError> {
    rows.into_iter().map(decode).collect()
}

/// Appends an event through `executor`, which is the pool or a transaction
/// that the event belongs to under ADR 0045, for a request from `client`
/// when one is known.
pub(super) async fn insert_event<'e>(
    executor: impl SqliteExecutor<'e>,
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
    executor: impl SqliteExecutor<'e>,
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
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(recorded_at)
    .bind(actor_columns.kind)
    .bind(actor_columns.user_id.map(|id| id.hyphenated()))
    .bind(actor_columns.rule_id)
    .bind(action.as_str())
    .bind(subject_columns.kind)
    .bind(&*subject_columns.id)
    .bind(subject_columns.thread)
    .bind(daemon.map(|daemon| daemon.as_uuid().hyphenated()))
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
impl AuditLog for SqliteStorage {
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
            "WHERE recorded_at >= ? AND recorded_at < ? ORDER BY id"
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
        let rows = sqlx::query_as(select_events!(
            "WHERE subject_kind = ? AND subject_id = ? AND subject_thread IS ? ORDER BY id"
        ))
        .bind(columns.kind)
        .bind(&*columns.id)
        .bind(columns.thread)
        .fetch_all(&self.pool)
        .await?;
        decode_all(rows)
    }

    async fn audit_events_by_actor(
        &self,
        actor: &AuditActor,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let columns = ActorColumns::from(actor);
        // A daemon actor fills only `daemon_id`, which other actors may also fill.
        let daemon = match actor {
            AuditActor::Daemon(daemon) => Some(daemon.as_uuid().hyphenated()),
            _ => None,
        };
        let rows = sqlx::query_as(select_events!(
            "WHERE actor_kind = ? AND actor_user_id IS ? AND actor_rule_id IS ? \
             AND (actor_kind <> 'daemon' OR daemon_id = ?) ORDER BY id"
        ))
        .bind(columns.kind)
        .bind(columns.user_id.map(|id| id.hyphenated()))
        .bind(columns.rule_id)
        .bind(daemon)
        .fetch_all(&self.pool)
        .await?;
        decode_all(rows)
    }

    async fn audit_events_for_daemon(
        &self,
        daemon: DaemonId,
    ) -> Result<Vec<AuditEvent>, StorageError> {
        let rows = sqlx::query_as(select_events!("WHERE daemon_id = ? ORDER BY id"))
            .bind(daemon.as_uuid().hyphenated())
            .fetch_all(&self.pool)
            .await?;
        decode_all(rows)
    }
}

#[cfg(test)]
impl crate::storage::audit::conformance::RawStatement for SqliteStorage {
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
    use crate::test_support::TempDir;

    async fn open(dir: &TempDir) -> SqliteStorage {
        SqliteStorage::open(&dir.path().join("coordinator.db"))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn insert_or_replace_cannot_overwrite_an_event() {
        let dir = TempDir::new();
        let storage = open(&dir).await;
        let event = storage
            .append_audit_event(
                &AuditActor::Coordinator,
                AuditAction::Landed,
                &AuditSubject::Task("task-1".to_owned()),
            )
            .await
            .unwrap();

        // REPLACE deletes the conflicting row without firing the delete trigger.
        let error = storage
            .execute_raw(&format!(
                "INSERT OR REPLACE INTO audit_events (id, recorded_at, actor_kind, action, \
                 subject_kind, subject_id) VALUES ({}, 0, 'coordinator', 'landed', 'task', 'other')",
                event.id.as_i64()
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("append-only"), "{error}");

        let events = storage
            .audit_events_by_actor(&AuditActor::Coordinator)
            .await
            .unwrap();
        assert_eq!(events, vec![event]);
        storage.close().await;
    }

    #[tokio::test]
    async fn recorded_at_is_stored_as_integer_microseconds() {
        let dir = TempDir::new();
        let storage = open(&dir).await;
        let event = storage
            .append_audit_event(
                &AuditActor::Coordinator,
                AuditAction::Landed,
                &AuditSubject::Task("task-1".to_owned()),
            )
            .await
            .unwrap();

        let (kind, stored): (String, i64) =
            sqlx::query_as("SELECT typeof(recorded_at), recorded_at FROM audit_events")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(kind, "integer");
        assert_eq!(time_from_micros(stored), event.recorded_at);
        storage.close().await;
    }
}
