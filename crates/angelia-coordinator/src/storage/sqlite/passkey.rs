//! [`PasskeyStorage`] for SQLite, on the tables of `0005_passkeys.sql`.
//!
//! Ids are hyphenated `TEXT`, times are `INTEGER` microseconds under
//! ADR 0038, and byte strings are `BLOB`s. Taking a challenge is one
//! `DELETE ... RETURNING`, so two callers with one challenge cannot both
//! receive it.
//!
//! A registration and a removal each commit with their audit event in one
//! transaction under `BEGIN IMMEDIATE`. A removal commits on the durable
//! connection of ADR 0056, so the passkey it removes cannot come back after
//! power loss. A registration stays at `NORMAL`, since a lost one leaves the
//! owner to register the passkey again and loses its event with it.

use std::net::IpAddr;
use std::time::SystemTime;

use async_trait::async_trait;
use sqlx::Connection as _;
use uuid::fmt::Hyphenated;

use super::audit::insert_event;
use super::{SqliteStorage, decode};
use crate::storage::audit::{
    AuditAction, AuditActor, AuditSubject, micros_at_or_after, time_from_micros,
};
use crate::storage::passkey::{
    ChallengePurpose, PASSKEY_COLUMNS, Passkey, PasskeyChallenge, PasskeyStorage, passkey_from_row,
    passkey_insert_error,
};
use crate::storage::{StorageError, TokenHash, User, UserId};

/// A passkey row as SQLite returns it.
type SqlitePasskeyRow = (Vec<u8>, Hyphenated, Vec<u8>, i64, i64, Option<i64>);

fn decode_passkey(
    (credential_id, user, public_key, sign_count, created_at, last_used_at): SqlitePasskeyRow,
) -> Result<Passkey, StorageError> {
    passkey_from_row((
        credential_id,
        user.into_uuid(),
        public_key,
        sign_count,
        created_at,
        last_used_at,
    ))
}

#[async_trait]
impl PasskeyStorage for SqliteStorage {
    async fn put_passkey_challenge(
        &self,
        challenge: &PasskeyChallenge,
        limit: u64,
    ) -> Result<bool, StorageError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let created_at = micros_at_or_after(challenge.created_at);
        sqlx::query("DELETE FROM passkey_challenges WHERE expires_at <= ?")
            .bind(created_at)
            .execute(&mut *tx)
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO passkey_challenges \
             (challenge_hash, purpose, user_id, created_at, expires_at) \
             SELECT ?, ?, ?, ?, ? \
             WHERE (SELECT count(*) FROM passkey_challenges WHERE purpose = ?) < ?",
        )
        .bind(challenge.hash.as_bytes().as_slice())
        .bind(challenge.purpose.column())
        .bind(
            challenge
                .purpose
                .user()
                .map(|user| user.as_uuid().hyphenated()),
        )
        .bind(created_at)
        .bind(micros_at_or_after(challenge.expires_at))
        .bind(challenge.purpose.column())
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
        let row: Option<(String, Option<Hyphenated>, i64, i64)> = sqlx::query_as(
            "DELETE FROM passkey_challenges WHERE challenge_hash = ? \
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
        let user = user.map(|user| UserId::from_uuid(user.into_uuid()));
        Ok(Some(PasskeyChallenge {
            hash: *hash,
            purpose: ChallengePurpose::from_row(&purpose, user)?,
            created_at: time_from_micros(created_at),
            expires_at: time_from_micros(expires_at),
        }))
    }

    async fn add_passkey(&self, passkey: &Passkey, client: IpAddr) -> Result<(), StorageError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO passkeys \
             (credential_id, user_id, public_key, sign_count, created_at, last_used_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(passkey.credential_id.as_slice())
        .bind(passkey.user.as_uuid().hyphenated())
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
            "SELECT users.id, users.issuer, users.subject, users.display_name, {PASSKEY_COLUMNS} \
             FROM passkeys JOIN users ON users.id = passkeys.user_id \
             WHERE passkeys.credential_id = ?"
        );
        #[allow(clippy::type_complexity)]
        let row: Option<(
            Hyphenated,
            String,
            String,
            Option<String>,
            Vec<u8>,
            Hyphenated,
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
                    decode((id, issuer, subject, display_name)),
                    decode_passkey((credential, owner, key, count, created, used))?,
                ))
            },
        )
        .transpose()
    }

    async fn passkeys(&self, user: UserId) -> Result<Vec<Passkey>, StorageError> {
        let sql = format!(
            "SELECT {PASSKEY_COLUMNS} FROM passkeys WHERE user_id = ? \
             ORDER BY created_at, credential_id"
        );
        let rows: Vec<SqlitePasskeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user.as_uuid().hyphenated())
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(decode_passkey).collect()
    }

    async fn remove_passkey(
        &self,
        user: UserId,
        credential_id: &[u8],
        client: IpAddr,
    ) -> Result<bool, StorageError> {
        let mut connection = self.durable_connection().await?;
        // Dropping the transaction without a commit rolls it back.
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query("DELETE FROM passkeys WHERE credential_id = ? AND user_id = ?")
            .bind(credential_id)
            .bind(user.as_uuid().hyphenated())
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
        let count = i64::from(sign_count);
        let result = sqlx::query(
            "UPDATE passkeys SET sign_count = ?, last_used_at = ? \
             WHERE credential_id = ? AND (sign_count < ? OR (sign_count = 0 AND ? = 0))",
        )
        .bind(count)
        .bind(micros_at_or_after(now))
        .bind(credential_id)
        .bind(count)
        .bind(count)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
