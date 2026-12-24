//! [`DaemonStorage`] for SQLite, on the tables of `0004_daemons.sql`.
//!
//! Ids are hyphenated `TEXT`, times are `INTEGER` microseconds under
//! ADR 0038, and token hashes are 32-byte `BLOB`s. Every write runs under
//! `BEGIN IMMEDIATE`, which takes the write lock before the first read, so
//! two callers presenting the same join token or the same pending daemon
//! token are serialized and only the first changes anything.
//!
//! Enrollment, a new pending token and revocation commit on the durable
//! connection of ADR 0056. The first two hand the daemon a token it keeps in
//! place of the one it held, and a revocation must not come back after power
//! loss. Moving a pending token to the current slot stays at `NORMAL`, since
//! a lost move leaves the daemon's token in the pending slot, where its next
//! use moves it again.

use std::time::SystemTime;

use async_trait::async_trait;
use sqlx::Connection as _;
use uuid::fmt::Hyphenated;

use super::SqliteStorage;
use super::audit::insert_event;
use crate::storage::audit::{
    AuditAction, AuditActor, AuditSubject, micros_at_or_after, time_from_micros,
};
use crate::storage::daemon::{CURRENT, DAEMON_COLUMNS, DaemonRow, PENDING, daemon_from_row};
use crate::storage::{
    Daemon, DaemonId, DaemonStorage, EnrollOutcome, JoinToken, JoinTokenId, NewDaemon,
    RevokeOutcome, StorageError, TokenHash, UserId,
};

/// A daemon row as SQLite returns it.
type SqliteDaemonRow = (
    Hyphenated,
    String,
    Option<String>,
    Hyphenated,
    i64,
    Option<i64>,
);

fn decode((id, tenant, name, enrolled_by, enrolled_at, revoked_at): SqliteDaemonRow) -> Daemon {
    let row: DaemonRow = (
        id.into_uuid(),
        tenant,
        name,
        enrolled_by.into_uuid(),
        enrolled_at,
        revoked_at,
    );
    daemon_from_row(row)
}

async fn select_daemon<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    id: DaemonId,
) -> Result<Option<Daemon>, StorageError> {
    let sql = format!("SELECT {DAEMON_COLUMNS} FROM daemons WHERE id = ?");
    let row = sqlx::query_as::<_, SqliteDaemonRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_uuid().hyphenated())
        .fetch_optional(executor)
        .await?;
    Ok(row.map(decode))
}

#[async_trait]
impl DaemonStorage for SqliteStorage {
    async fn create_join_token(&self, token: &JoinToken) -> Result<(), StorageError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let created_at = micros_at_or_after(token.created_at);
        sqlx::query("DELETE FROM daemon_join_tokens WHERE expires_at <= ?")
            .bind(created_at)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO daemon_join_tokens (id, token_hash, created_by, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(token.id.as_uuid().hyphenated())
        .bind(token.hash.as_bytes().as_slice())
        .bind(token.created_by.as_uuid().hyphenated())
        .bind(created_at)
        .bind(micros_at_or_after(token.expires_at))
        .execute(&mut *tx)
        .await?;
        insert_event(
            &mut *tx,
            &AuditActor::User(token.created_by),
            AuditAction::JoinTokenCreated,
            &AuditSubject::JoinToken(token.id),
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn enroll_daemon(
        &self,
        presented: &TokenHash,
        now: SystemTime,
        daemon: NewDaemon<'_>,
    ) -> Result<EnrollOutcome, StorageError> {
        let mut connection = self.durable_connection().await?;
        // Dropping the transaction without a commit rolls it back.
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let pending: Option<(Hyphenated, Hyphenated, i64)> = sqlx::query_as(
            "SELECT id, created_by, expires_at FROM daemon_join_tokens WHERE token_hash = ?",
        )
        .bind(presented.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((join_id, created_by, expires_at)) = pending else {
            return Ok(EnrollOutcome::Unknown);
        };
        sqlx::query("DELETE FROM daemon_join_tokens WHERE id = ?")
            .bind(join_id)
            .execute(&mut *tx)
            .await?;
        let now = micros_at_or_after(now);
        if expires_at <= now {
            tx.commit().await?;
            return Ok(EnrollOutcome::Expired);
        }

        let id = DaemonId::generate();
        sqlx::query(
            "INSERT INTO daemons (id, tenant, name, enrolled_by, enrolled_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id.as_uuid().hyphenated())
        .bind(daemon.tenant)
        .bind(daemon.name)
        .bind(created_by)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO daemon_tokens (token_hash, daemon_id, slot, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(daemon.token.as_bytes().as_slice())
        .bind(id.as_uuid().hyphenated())
        .bind(CURRENT)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        insert_event(
            &mut *tx,
            &AuditActor::Daemon(id),
            AuditAction::DaemonEnrolled,
            &AuditSubject::JoinToken(JoinTokenId::from_uuid(join_id.into_uuid())),
            None,
        )
        .await?;
        let enrolled = select_daemon(&mut *tx, id).await?;
        tx.commit().await?;
        enrolled
            .map(EnrollOutcome::Enrolled)
            .ok_or(StorageError::Query(sqlx::Error::RowNotFound))
    }

    async fn authenticate_daemon(&self, hash: &TokenHash) -> Result<Option<Daemon>, StorageError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let found: Option<(Hyphenated, String)> = sqlx::query_as(
            "SELECT daemon_tokens.daemon_id, daemon_tokens.slot FROM daemon_tokens \
             JOIN daemons ON daemons.id = daemon_tokens.daemon_id \
             WHERE daemon_tokens.token_hash = ? AND daemons.revoked_at IS NULL",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, slot)) = found else {
            return Ok(None);
        };
        let id = DaemonId::from_uuid(id.into_uuid());
        if slot == PENDING {
            sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = ? AND slot = ?")
                .bind(id.as_uuid().hyphenated())
                .bind(CURRENT)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE daemon_tokens SET slot = ? WHERE token_hash = ?")
                .bind(CURRENT)
                .bind(hash.as_bytes().as_slice())
                .execute(&mut *tx)
                .await?;
            insert_event(
                &mut *tx,
                &AuditActor::Daemon(id),
                AuditAction::DaemonTokenRotated,
                &AuditSubject::Daemon(id),
                None,
            )
            .await?;
        }
        let daemon = select_daemon(&mut *tx, id).await?;
        tx.commit().await?;
        Ok(daemon)
    }

    async fn put_pending_daemon_token(
        &self,
        daemon: DaemonId,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<bool, StorageError> {
        let mut connection = self.durable_connection().await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM daemons WHERE id = ? AND revoked_at IS NULL)",
        )
        .bind(daemon.as_uuid().hyphenated())
        .fetch_one(&mut *tx)
        .await?;
        if !active {
            return Ok(false);
        }
        sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = ? AND slot = ?")
            .bind(daemon.as_uuid().hyphenated())
            .bind(PENDING)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO daemon_tokens (token_hash, daemon_id, slot, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(daemon.as_uuid().hyphenated())
        .bind(PENDING)
        .bind(micros_at_or_after(now))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn revoke_daemon(
        &self,
        daemon: DaemonId,
        by: UserId,
        now: SystemTime,
    ) -> Result<RevokeOutcome, StorageError> {
        let mut connection = self.durable_connection().await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let Some(mut found) = select_daemon(&mut *tx, daemon).await? else {
            return Ok(RevokeOutcome::Unknown);
        };
        if found.revoked_at.is_some() {
            return Ok(RevokeOutcome::AlreadyRevoked(found));
        }
        // A clock that stepped back still revokes after enrollment.
        let revoked_at = micros_at_or_after(now).max(micros_at_or_after(found.enrolled_at));
        sqlx::query("UPDATE daemons SET revoked_at = ? WHERE id = ?")
            .bind(revoked_at)
            .bind(daemon.as_uuid().hyphenated())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = ?")
            .bind(daemon.as_uuid().hyphenated())
            .execute(&mut *tx)
            .await?;
        insert_event(
            &mut *tx,
            &AuditActor::User(by),
            AuditAction::DaemonRevoked,
            &AuditSubject::Daemon(daemon),
            None,
        )
        .await?;
        tx.commit().await?;
        found.revoked_at = Some(time_from_micros(revoked_at));
        Ok(RevokeOutcome::Revoked(found))
    }

    async fn daemon(&self, id: DaemonId) -> Result<Option<Daemon>, StorageError> {
        select_daemon(&self.pool, id).await
    }

    async fn daemons(&self) -> Result<Vec<Daemon>, StorageError> {
        let sql = format!("SELECT {DAEMON_COLUMNS} FROM daemons ORDER BY id");
        let rows = sqlx::query_as::<_, SqliteDaemonRow>(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(decode).collect())
    }
}
