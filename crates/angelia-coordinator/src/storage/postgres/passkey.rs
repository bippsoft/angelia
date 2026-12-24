//! [`PasskeyStorage`] for Postgres, on the tables of `0005_passkeys.sql`.
//!
//! Times are `bigint` microseconds under ADR 0038 and byte strings are
//! `bytea`. Taking a challenge is one `DELETE ... RETURNING`. A second
//! caller with the same challenge waits on the row lock the first one holds
//! and then finds the row gone, so at most one receives it.
//!
//! A registration and a removal each commit with their audit event in one
//! transaction.

use std::net::IpAddr;
use std::time::SystemTime;

use async_trait::async_trait;
use uuid::Uuid;

use super::audit::insert_event;
use super::{PostgresStorage, USER_COLUMNS};
use crate::storage::audit::{
    AuditAction, AuditActor, AuditSubject, micros_at_or_after, time_from_micros,
};
use crate::storage::passkey::{
    ChallengePurpose, PASSKEY_COLUMNS, Passkey, PasskeyChallenge, PasskeyRow, PasskeyStorage,
    passkey_from_row, passkey_insert_error,
};
use crate::storage::{StorageError, TokenHash, User, UserId, user_from_row};

#[async_trait]
impl PasskeyStorage for PostgresStorage {
    async fn put_passkey_challenge(
        &self,
        challenge: &PasskeyChallenge,
        limit: u64,
    ) -> Result<bool, StorageError> {
        let mut tx = self.pool.begin().await?;
        let created_at = micros_at_or_after(challenge.created_at);
        sqlx::query("DELETE FROM passkey_challenges WHERE expires_at <= $1")
            .bind(created_at)
            .execute(&mut *tx)
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO passkey_challenges \
             (challenge_hash, purpose, user_id, created_at, expires_at) \
             SELECT $1, $2, $3, $4, $5 \
             WHERE (SELECT count(*) FROM passkey_challenges WHERE purpose = $2) < $6",
        )
        .bind(challenge.hash.as_bytes().as_slice())
        .bind(challenge.purpose.column())
        .bind(challenge.purpose.user().map(|user| user.as_uuid()))
        .bind(created_at)
        .bind(micros_at_or_after(challenge.expires_at))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(inserted == 1)
    }

    async fn take_passkey_challenge(
        &self,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<Option<PasskeyChallenge>, StorageError> {
        let row: Option<(String, Option<Uuid>, i64, i64)> = sqlx::query_as(
            "DELETE FROM passkey_challenges WHERE challenge_hash = $1 \
             RETURNING purpose, user_id, created_at, expires_at",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await?;
        let Some((purpose, user, created_at, expires_at)) = row else {
            return Ok(None);
        };
        if expires_at <= micros_at_or_after(now) {
            return Ok(None);
        }
        Ok(Some(PasskeyChallenge {
            hash: *hash,
            purpose: ChallengePurpose::from_row(&purpose, user.map(UserId::from_uuid))?,
            created_at: time_from_micros(created_at),
            expires_at: time_from_micros(expires_at),
        }))
    }

    async fn add_passkey(&self, passkey: &Passkey, client: IpAddr) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO passkeys \
             (credential_id, user_id, public_key, sign_count, created_at, last_used_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(passkey.credential_id.as_slice())
        .bind(passkey.user.as_uuid())
        .bind(passkey.public_key.as_slice())
        .bind(i64::from(passkey.sign_count))
        .bind(micros_at_or_after(passkey.created_at))
        .bind(passkey.last_used_at.map(micros_at_or_after))
        .execute(&mut *tx)
        .await
        .map_err(passkey_insert_error)?;
        insert_event(
            &mut *tx,
            &AuditActor::User(passkey.user),
            AuditAction::PasskeyRegistered,
            &AuditSubject::Passkey(passkey.credential_id.clone()),
            Some(client),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn passkey(&self, credential_id: &[u8]) -> Result<Option<(User, Passkey)>, StorageError> {
        let sql = format!(
            "SELECT {USER_COLUMNS}, {PASSKEY_COLUMNS} \
             FROM passkeys JOIN users ON users.id = passkeys.user_id \
             WHERE passkeys.credential_id = $1"
        );
        #[allow(clippy::type_complexity)]
        let row: Option<(
            Uuid,
            String,
            String,
            Option<String>,
            Vec<u8>,
            Uuid,
            Vec<u8>,
            i64,
            i64,
            Option<i64>,
        )> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(credential_id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(
            |(id, issuer, subject, display_name, credential, owner, key, count, created, used)| {
                Ok((
                    user_from_row((id, issuer, subject, display_name)),
                    passkey_from_row((credential, owner, key, count, created, used))?,
                ))
            },
        )
        .transpose()
    }

    async fn passkeys(&self, user: UserId) -> Result<Vec<Passkey>, StorageError> {
        let sql = format!(
            "SELECT {PASSKEY_COLUMNS} FROM passkeys WHERE user_id = $1 \
             ORDER BY created_at, credential_id"
        );
        let rows: Vec<PasskeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user.as_uuid())
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(passkey_from_row).collect()
    }

    async fn remove_passkey(
        &self,
        user: UserId,
        credential_id: &[u8],
        client: IpAddr,
    ) -> Result<bool, StorageError> {
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query("DELETE FROM passkeys WHERE credential_id = $1 AND user_id = $2")
            .bind(credential_id)
            .bind(user.as_uuid())
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() != 1 {
            return Ok(false);
        }
        insert_event(
            &mut *tx,
            &AuditActor::User(user),
            AuditAction::PasskeyRemoved,
            &AuditSubject::Passkey(credential_id.to_vec()),
            Some(client),
        )
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn use_passkey(
        &self,
        credential_id: &[u8],
        sign_count: u32,
        now: SystemTime,
    ) -> Result<bool, StorageError> {
        let result = sqlx::query(
            "UPDATE passkeys SET sign_count = $1, last_used_at = $2 \
             WHERE credential_id = $3 AND (sign_count < $1 OR (sign_count = 0 AND $1 = 0))",
        )
        .bind(i64::from(sign_count))
        .bind(micros_at_or_after(now))
        .bind(credential_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
