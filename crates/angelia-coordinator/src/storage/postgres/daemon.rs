//! [`DaemonStorage`] for Postgres, on the tables of `0004_daemons.sql`.
//!
//! Ids are `uuid`, times are `bigint` microseconds under ADR 0038, and token
//! hashes are 32-byte `bytea`s. Where SQLite takes its write lock with
//! `BEGIN IMMEDIATE`, each write here locks the row it decides on with
//! `SELECT ... FOR UPDATE` before it reads anything else. A second caller
//! waits on that lock, and under READ COMMITTED it then reads the row as the
//! first caller left it, so a used join token is gone and a promoted token
//! is already current.

use std::time::SystemTime;

use async_trait::async_trait;
use uuid::Uuid;

use super::PostgresStorage;
use super::audit::insert_event;
use crate::storage::audit::{
    AuditAction, AuditActor, AuditSubject, micros_at_or_after, time_from_micros,
};
use crate::storage::daemon::{CURRENT, DAEMON_COLUMNS, DaemonRow, PENDING, daemon_from_row};
use crate::storage::{
    Daemon, DaemonId, DaemonStorage, EnrollOutcome, JoinToken, JoinTokenId, NewDaemon,
    RevokeOutcome, StorageError, TokenHash, UserId,
};

async fn select_daemon<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: DaemonId,
    lock: bool,
) -> Result<Option<Daemon>, StorageError> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    let sql = format!("SELECT {DAEMON_COLUMNS} FROM daemons WHERE id = $1{lock}");
    let row = sqlx::query_as::<_, DaemonRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    Ok(row.map(daemon_from_row))
}

#[async_trait]
impl DaemonStorage for PostgresStorage {
    async fn create_join_token(&self, token: &JoinToken) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await?;
        let created_at = micros_at_or_after(token.created_at);
        sqlx::query("DELETE FROM daemon_join_tokens WHERE expires_at <= $1")
            .bind(created_at)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO daemon_join_tokens (id, token_hash, created_by, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(token.id.as_uuid())
        .bind(token.hash.as_bytes().as_slice())
        .bind(token.created_by.as_uuid())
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
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin().await?;
        let pending: Option<(Uuid, Uuid, i64)> = sqlx::query_as(
            "SELECT id, created_by, expires_at FROM daemon_join_tokens \
             WHERE token_hash = $1 FOR UPDATE",
        )
        .bind(presented.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((join_id, created_by, expires_at)) = pending else {
            return Ok(EnrollOutcome::Unknown);
        };
        sqlx::query("DELETE FROM daemon_join_tokens WHERE id = $1")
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
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id.as_uuid())
        .bind(daemon.tenant)
        .bind(daemon.name)
        .bind(created_by)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO daemon_tokens (token_hash, daemon_id, slot, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(daemon.token.as_bytes().as_slice())
        .bind(id.as_uuid())
        .bind(CURRENT)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        insert_event(
            &mut *tx,
            &AuditActor::Daemon(id),
            AuditAction::DaemonEnrolled,
            &AuditSubject::JoinToken(JoinTokenId::from_uuid(join_id)),
            None,
        )
        .await?;
        let enrolled = select_daemon(&mut *tx, id, false).await?;
        tx.commit().await?;
        enrolled
            .map(EnrollOutcome::Enrolled)
            .ok_or(StorageError::Query(sqlx::Error::RowNotFound))
    }

    async fn authenticate_daemon(&self, hash: &TokenHash) -> Result<Option<Daemon>, StorageError> {
        let mut tx = self.pool.begin().await?;
        let found: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT daemon_tokens.daemon_id, daemon_tokens.slot FROM daemon_tokens \
             JOIN daemons ON daemons.id = daemon_tokens.daemon_id \
             WHERE daemon_tokens.token_hash = $1 AND daemons.revoked_at IS NULL \
             FOR UPDATE OF daemon_tokens",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, slot)) = found else {
            return Ok(None);
        };
        let id = DaemonId::from_uuid(id);
        if slot == PENDING {
            sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = $1 AND slot = $2")
                .bind(id.as_uuid())
                .bind(CURRENT)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE daemon_tokens SET slot = $1 WHERE token_hash = $2")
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
        let daemon = select_daemon(&mut *tx, id, false).await?;
        tx.commit().await?;
        Ok(daemon)
    }

    async fn put_pending_daemon_token(
        &self,
        daemon: DaemonId,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<bool, StorageError> {
        let mut tx = self.pool.begin().await?;
        // The lock serializes rotations of one daemon with each other and with its revocation.
        let found = select_daemon(&mut *tx, daemon, true).await?;
        if !found.is_some_and(|found| found.revoked_at.is_none()) {
            return Ok(false);
        }
        sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = $1 AND slot = $2")
            .bind(daemon.as_uuid())
            .bind(PENDING)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO daemon_tokens (token_hash, daemon_id, slot, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(daemon.as_uuid())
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
        let mut tx = self.pool.begin().await?;
        let Some(mut found) = select_daemon(&mut *tx, daemon, true).await? else {
            return Ok(RevokeOutcome::Unknown);
        };
        if found.revoked_at.is_some() {
            return Ok(RevokeOutcome::AlreadyRevoked(found));
        }
        // A clock that stepped back still revokes after enrollment.
        let revoked_at = micros_at_or_after(now).max(micros_at_or_after(found.enrolled_at));
        sqlx::query("UPDATE daemons SET revoked_at = $1 WHERE id = $2")
            .bind(revoked_at)
            .bind(daemon.as_uuid())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM daemon_tokens WHERE daemon_id = $1")
            .bind(daemon.as_uuid())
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
        select_daemon(&self.pool, id, false).await
    }

    async fn daemons(&self) -> Result<Vec<Daemon>, StorageError> {
        let sql = format!("SELECT {DAEMON_COLUMNS} FROM daemons ORDER BY id");
        let rows = sqlx::query_as::<_, DaemonRow>(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(daemon_from_row).collect())
    }
}
