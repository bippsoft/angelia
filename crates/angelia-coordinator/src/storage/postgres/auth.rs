//! [`AuthStorage`] for Postgres, on the tables of `0003_local_accounts.sql`.
//!
//! Times are `bigint` microseconds under ADR 0038, converted with the same
//! helpers as the audit log, and token hashes are 32-byte `bytea`s.
//!
//! Completing the bootstrap locks the token row with `SELECT ... FOR UPDATE`
//! before it reads anything else, where SQLite takes its write lock with
//! `BEGIN IMMEDIATE`. A second caller with the same token waits on that lock.
//! Under Postgres's default READ COMMITTED isolation each statement sees
//! every transaction committed before it started, so once the first caller
//! commits, the second finds the token row gone and the owner's password in
//! place, and reports that the owner exists.
//!
//! A logout deletes the session and appends its audit event in one
//! transaction. A second logout of the same session waits on the row lock
//! the first one holds and then deletes nothing, so only one appends.

use std::net::IpAddr;
use std::time::SystemTime;

use async_trait::async_trait;
use uuid::Uuid;

use super::audit::insert_event;
use super::{PostgresStorage, USER_COLUMNS, insert_user};
use crate::storage::audit::{
    AuditAction, AuditActor, AuditSubject, micros_at_or_after, time_from_micros,
};
use crate::storage::auth::{
    AuthStorage, BootstrapOutcome, BootstrapToken, StoredSession, TokenHash,
};
use crate::storage::{Identity, StorageError, User, UserId, user_from_row};
use crate::tenant;

fn token_hash(bytes: &[u8]) -> Result<TokenHash, StorageError> {
    <[u8; 32]>::try_from(bytes)
        .map(TokenHash::from_bytes)
        .map_err(|_| {
            StorageError::Query(sqlx::Error::Decode("a token hash is not 32 bytes".into()))
        })
}

const OWNER_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM local_passwords)";

#[async_trait]
impl AuthStorage for PostgresStorage {
    async fn owner_exists(&self) -> Result<bool, StorageError> {
        Ok(sqlx::query_scalar(OWNER_EXISTS)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn put_bootstrap_token(&self, token: &BootstrapToken) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO bootstrap_token (id, token_hash, issued_at, expires_at) \
             VALUES (1, $1, $2, $3) \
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
        let mut tx = self.pool.begin().await?;

        // The lock comes first, so the owner check below runs after any
        // bootstrap holding it has committed.
        let pending: Option<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT token_hash, expires_at FROM bootstrap_token WHERE id = 1 FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?;

        let owner_exists: bool = sqlx::query_scalar(OWNER_EXISTS).fetch_one(&mut *tx).await?;
        if owner_exists {
            return Ok(BootstrapOutcome::OwnerExists);
        }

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
        insert_user(&mut *tx, id.as_uuid(), identity, display_name).await?;
        sqlx::query(
            "INSERT INTO local_passwords (user_id, password_hash, updated_at) VALUES ($1, $2, $3)",
        )
        .bind(id.as_uuid())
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
        let sql = format!(
            "SELECT {USER_COLUMNS}, local_passwords.password_hash \
             FROM users JOIN local_passwords ON local_passwords.user_id = users.id \
             WHERE users.issuer = $1 AND users.subject = $2"
        );
        let row: Option<(Uuid, String, String, Option<String>, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(&identity.issuer)
                .bind(&identity.subject)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(id, issuer, subject, display_name, hash)| {
            (user_from_row((id, issuer, subject, display_name)), hash)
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
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(user.as_uuid())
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
        let sql = format!(
            "SELECT {USER_COLUMNS}, sessions.created_at, sessions.expires_at \
             FROM sessions JOIN users ON users.id = sessions.user_id \
             WHERE sessions.token_hash = $1 AND sessions.expires_at > $2"
        );
        let row: Option<(Uuid, String, String, Option<String>, i64, i64)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(hash.as_bytes().as_slice())
                .bind(micros_at_or_after(now))
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(
            |(id, issuer, subject, display_name, created_at, expires_at)| StoredSession {
                user: user_from_row((id, issuer, subject, display_name)),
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
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin().await?;
        let deleted: Option<(Uuid, i64)> = sqlx::query_as(
            "DELETE FROM sessions WHERE token_hash = $1 RETURNING user_id, expires_at",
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
                &AuditActor::User(UserId::from_uuid(user)),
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
        let result = sqlx::query("DELETE FROM sessions WHERE expires_at <= $1")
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
    use crate::storage::conformance::Fixture as _;
    use crate::storage::postgres::tests::PostgresFixture;
    use crate::storage::{Identity, Storage as _};

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn times_are_bigint_microseconds_and_hashes_are_bytea() {
        let fixture = PostgresFixture::new().await;
        let storage = fixture.open().await;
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

        let token: (String, String, i64, i64) = sqlx::query_as(
            "SELECT pg_typeof(token_hash)::text, pg_typeof(issued_at)::text, issued_at, expires_at \
             FROM bootstrap_token",
        )
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        let session: (String, String, i64, i64) = sqlx::query_as(
            "SELECT pg_typeof(token_hash)::text, pg_typeof(created_at)::text, created_at, expires_at \
             FROM sessions",
        )
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        for (hash_kind, time_kind, issued, expires) in [token, session] {
            assert_eq!(
                (hash_kind.as_str(), time_kind.as_str()),
                ("bytea", "bigint")
            );
            assert_eq!(issued, 1_800_000_000_123_456);
            assert_eq!(expires, 1_800_003_600_123_456);
            assert_eq!(time_from_micros(expires), expires_at);
        }
        storage.close().await;
    }
}
