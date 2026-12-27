//! [`AuthStorage`] for SQLite, on the tables of `0003_local_accounts.sql`.
//!
//! Times are `INTEGER` microseconds under ADR 0038, converted with the same
//! helpers as the audit log, and token hashes are 32-byte `BLOB`s.
//! Completing the bootstrap runs under `BEGIN IMMEDIATE`, which takes the
//! write lock before the first read, so two callers presenting the same
//! token are serialized and only the first finds it.
//!
//! A logout deletes the session and appends its audit event in one
//! transaction under `BEGIN IMMEDIATE`, on the durable connection of
//! ADR 0056, so the session it ends cannot come back after power loss.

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
use crate::storage::auth::{
    AuthStorage, BootstrapOutcome, BootstrapToken, StoredSession, TokenHash,
};
use crate::storage::{Identity, StorageError, User, UserId, user_insert_error};
use crate::tenant;

/// A user row followed by the password hash.
type UserWithPassword = (Hyphenated, String, String, Option<String>, String);

fn token_hash(bytes: &[u8]) -> Result<TokenHash, StorageError> {
    <[u8; 32]>::try_from(bytes)
        .map(TokenHash::from_bytes)
        .map_err(|_| {
            StorageError::Query(sqlx::Error::Decode("a token hash is not 32 bytes".into()))
        })
}

#[async_trait]
impl AuthStorage for SqliteStorage {
    async fn owner_exists(&self) -> Result<bool, StorageError> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM local_passwords)")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn put_bootstrap_token(&self, token: &BootstrapToken) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO bootstrap_token (id, token_hash, issued_at, expires_at) VALUES (1, ?, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET token_hash = excluded.token_hash, \
             issued_at = excluded.issued_at, expires_at = excluded.expires_at",
        )
        .bind(token.hash.as_bytes().as_slice())
        .bind(micros_at_or_after(token.issued_at))
        .bind(micros_at_or_after(token.expires_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn bootstrap_token(&self) -> Result<Option<BootstrapToken>, StorageError> {
        let row: Option<(Vec<u8>, i64, i64)> = sqlx::query_as(
            "SELECT token_hash, issued_at, expires_at FROM bootstrap_token WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(hash, issued_at, expires_at)| {
            Ok(BootstrapToken {
                hash: token_hash(&hash)?,
                issued_at: time_from_micros(issued_at),
                expires_at: time_from_micros(expires_at),
            })
        })
        .transpose()
    }

    async fn complete_bootstrap(
        &self,
        presented: &TokenHash,
        now: SystemTime,
        identity: &Identity,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<BootstrapOutcome, StorageError> {
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let owner_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM local_passwords)")
                .fetch_one(&mut *tx)
                .await?;
        if owner_exists {
            return Ok(BootstrapOutcome::OwnerExists);
        }

        let pending: Option<(Vec<u8>, i64)> =
            sqlx::query_as("SELECT token_hash, expires_at FROM bootstrap_token WHERE id = 1")
                .fetch_optional(&mut *tx)
                .await?;
        let Some((hash, expires_at)) = pending else {
            return Ok(BootstrapOutcome::NoToken);
        };
        if token_hash(&hash)? != *presented {
            return Ok(BootstrapOutcome::Mismatch);
        }

        sqlx::query("DELETE FROM bootstrap_token WHERE id = 1")
            .execute(&mut *tx)
            .await?;
        if expires_at <= micros_at_or_after(now) {
            tx.commit().await?;
            return Ok(BootstrapOutcome::Expired);
        }

        let id = UserId::generate();
        sqlx::query("INSERT INTO users (id, issuer, subject, display_name) VALUES (?, ?, ?, ?)")
            .bind(id.as_uuid().hyphenated())
            .bind(&identity.issuer)
            .bind(&identity.subject)
            .bind(display_name)
            .execute(&mut *tx)
            .await
            .map_err(|error| user_insert_error(error, identity))?;
        sqlx::query(
            "INSERT INTO local_passwords (user_id, password_hash, updated_at) VALUES (?, ?, ?)",
        )
        .bind(id.as_uuid().hyphenated())
        .bind(password_hash)
        .bind(micros_at_or_after(now))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(BootstrapOutcome::Completed(User {
            id,
            identity: identity.clone(),
            display_name: display_name.map(str::to_owned),
        }))
    }

    async fn local_password(
        &self,
        identity: &Identity,
    ) -> Result<Option<(User, String)>, StorageError> {
        let row: Option<UserWithPassword> = sqlx::query_as(
            "SELECT users.id, users.issuer, users.subject, users.display_name, \
             local_passwords.password_hash \
             FROM users JOIN local_passwords ON local_passwords.user_id = users.id \
             WHERE users.issuer = ? AND users.subject = ?",
        )
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(id, issuer, subject, display_name, hash)| {
            (decode((id, issuer, subject, display_name)), hash)
        }))
    }

    async fn create_session(
        &self,
        hash: &TokenHash,
        user: UserId,
        created_at: SystemTime,
        expires_at: SystemTime,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(user.as_uuid().hyphenated())
        .bind(micros_at_or_after(created_at))
        .bind(micros_at_or_after(expires_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn session(
        &self,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<Option<StoredSession>, StorageError> {
        let row: Option<(Hyphenated, String, String, Option<String>, i64, i64)> = sqlx::query_as(
            "SELECT users.id, users.issuer, users.subject, users.display_name, \
             sessions.created_at, sessions.expires_at \
             FROM sessions JOIN users ON users.id = sessions.user_id \
             WHERE sessions.token_hash = ? AND sessions.expires_at > ?",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(micros_at_or_after(now))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(id, issuer, subject, display_name, created_at, expires_at)| StoredSession {
                user: decode((id, issuer, subject, display_name)),
                created_at: time_from_micros(created_at),
                expires_at: time_from_micros(expires_at),
            },
        ))
    }

    async fn delete_session(
        &self,
        hash: &TokenHash,
        now: SystemTime,
        client: IpAddr,
    ) -> Result<bool, StorageError> {
        let mut connection = self.durable_connection().await?;
        // Dropping the transaction without a commit rolls it back.
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let deleted: Option<(Hyphenated, i64)> = sqlx::query_as(
            "DELETE FROM sessions WHERE token_hash = ? RETURNING user_id, expires_at",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await?;
        let Some((user, expires_at)) = deleted else {
            return Ok(false);
        };
        if expires_at > micros_at_or_after(now) {
            insert_event(
                &mut *tx,
                &AuditActor::User(UserId::from_uuid(user.into_uuid())),
                AuditAction::LoggedOut,
                &AuditSubject::Tenant(tenant::single_tenant()),
                Some(client),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    async fn delete_expired_sessions(&self, now: SystemTime) -> Result<u64, StorageError> {
        let result = sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
            .bind(micros_at_or_after(now))
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::storage::{Identity, Storage as _};
    use crate::test_support::TempDir;

    #[tokio::test]
    async fn times_are_stored_as_integer_microseconds() {
        let dir = TempDir::new();
        let storage = SqliteStorage::open(&dir.path().join("coordinator.db"))
            .await
            .unwrap();
        let issued_at = UNIX_EPOCH + Duration::from_micros(1_800_000_000_123_456);
        let expires_at = issued_at + Duration::from_secs(3600);
        storage
            .put_bootstrap_token(&BootstrapToken {
                hash: TokenHash::of("token"),
                issued_at,
                expires_at,
            })
            .await
            .unwrap();
        let user = storage
            .create_user(&Identity::local("owner"), None)
            .await
            .unwrap();
        storage
            .create_session(&TokenHash::of("session"), user.id, issued_at, expires_at)
            .await
            .unwrap();

        let token: (String, i64, String, i64) = sqlx::query_as(
            "SELECT typeof(issued_at), issued_at, typeof(expires_at), expires_at FROM bootstrap_token",
        )
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        let session: (String, i64, String, i64) = sqlx::query_as(
            "SELECT typeof(created_at), created_at, typeof(expires_at), expires_at FROM sessions",
        )
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        for (issued_kind, issued, expires_kind, expires) in [token, session] {
            assert_eq!(
                (issued_kind.as_str(), expires_kind.as_str()),
                ("integer", "integer")
            );
            assert_eq!(issued, 1_800_000_000_123_456);
            assert_eq!(expires, 1_800_003_600_123_456);
            assert_eq!(time_from_micros(expires), expires_at);
        }
        storage.close().await;
    }
}
