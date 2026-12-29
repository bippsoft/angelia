//! The SQLite backend, used when `database.url` is unset, at
//! `${stateDir}/coordinator.db`.
//!
//! A user id is stored as `TEXT` in its hyphenated form, so the value reads
//! the same as the `uuid` column of the Postgres backend. `sqlx` encodes a
//! plain `Uuid` as a BLOB on SQLite, which a `STRICT` `TEXT` column rejects,
//! so ids are bound and decoded as [`Hyphenated`].
//!
//! Every pooled connection runs at `synchronous = NORMAL` under ADR 0056,
//! which keeps each commit through a crash of the coordinator and can lose
//! the latest commits on power loss or an OS crash. A write that must
//! survive those runs on `SqliteStorage::durable_connection`.

use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

use async_trait::async_trait;
use sqlx::migrate::Migrator;
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{
    Sqlite, SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteSynchronous,
};
use uuid::fmt::Hyphenated;

use super::{
    Identity, Storage, StorageError, User, UserId, UserRow, user_from_row, user_insert_error,
};

// The audit log on SQLite, under ADR 0038.
mod audit;
// `AuthStorage` for this backend, under ADR 0039.
mod auth;
// `DaemonStorage` for this backend, under ADR 0045.
mod daemon;
// `PasskeyStorage` for this backend, under ADR 0050.
mod passkey;
// `TaskStorage` for this backend, under ADR 0054.
mod task;
// `RuleStorage` for this backend, under ADR 0081.
mod rule;

/// The SQLite migrations, embedded at compile time from `migrations/sqlite/`.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations/sqlite");

/// A user row as SQLite returns it.
type SqliteUserRow = (Hyphenated, String, String, Option<String>);

fn decode((id, issuer, subject, display_name): SqliteUserRow) -> User {
    let row: UserRow = (id.into_uuid(), issuer, subject, display_name);
    user_from_row(row)
}

#[derive(Debug, Clone)]
pub struct SqliteStorage {
    pool: SqlitePool,
}

impl SqliteStorage {
    /// Opens the database at `path`, creating it and its directory on first
    /// start, and applies any migration not yet applied.
    pub async fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent().filter(|parent| !parent.exists()) {
            // The state directory holds the database, so only the service user may read it.
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|source| StorageError::CreateDirectory {
                    path: parent.to_owned(),
                    source,
                })?;
        }

        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .connect_with(options)
            .await
            .map_err(|source| StorageError::Open {
                path: path.to_owned(),
                source,
            })?;

        MIGRATOR.run(&pool).await?;
        tracing::info!(path = %path.display(), "opened SQLite storage and applied migrations");
        Ok(Self { pool })
    }

    /// Takes a connection out of the pool for a commit that must survive
    /// power loss or an OS crash, under ADR 0056.
    ///
    /// The connection runs at `synchronous = FULL` with `fullfsync` on, so a
    /// commit returns only after the write-ahead log reaches the disk, and on
    /// macOS the drive's cache too. It closes when it drops, so the setting
    /// never returns to the pool. SQLite refuses to change `synchronous`
    /// inside a transaction, so the caller begins its transaction on this
    /// connection.
    pub(super) async fn durable_connection(&self) -> Result<PoolConnection<Sqlite>, StorageError> {
        let mut connection = self.pool.acquire().await?;
        connection.close_on_drop();
        sqlx::query("PRAGMA synchronous = FULL")
            .execute(&mut *connection)
            .await?;
        sqlx::query("PRAGMA fullfsync = ON")
            .execute(&mut *connection)
            .await?;
        Ok(connection)
    }
}

#[async_trait]
impl Storage for SqliteStorage {
    async fn create_user(
        &self,
        identity: &Identity,
        display_name: Option<&str>,
    ) -> Result<User, StorageError> {
        let id = UserId::generate();
        sqlx::query("INSERT INTO users (id, issuer, subject, display_name) VALUES (?, ?, ?, ?)")
            .bind(id.as_uuid().hyphenated())
            .bind(&identity.issuer)
            .bind(&identity.subject)
            .bind(display_name)
            .execute(&self.pool)
            .await
            .map_err(|error| user_insert_error(error, identity))?;
        Ok(User {
            id,
            identity: identity.clone(),
            display_name: display_name.map(str::to_owned),
        })
    }

    async fn user(&self, id: UserId) -> Result<Option<User>, StorageError> {
        let row = sqlx::query_as::<_, SqliteUserRow>(
            "SELECT id, issuer, subject, display_name FROM users WHERE id = ?",
        )
        .bind(id.as_uuid().hyphenated())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(decode))
    }

    async fn user_by_identity(&self, identity: &Identity) -> Result<Option<User>, StorageError> {
        let row = sqlx::query_as::<_, SqliteUserRow>(
            "SELECT id, issuer, subject, display_name FROM users WHERE issuer = ? AND subject = ?",
        )
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(decode))
    }

    async fn users(&self) -> Result<Vec<User>, StorageError> {
        // SQLite compares TEXT with the BINARY collation, which is byte order.
        let rows = sqlx::query_as::<_, SqliteUserRow>(
            "SELECT id, issuer, subject, display_name FROM users ORDER BY issuer, subject",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(decode).collect())
    }

    async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::*;
    use crate::storage::conformance::{Fixture, storage_tests};
    use crate::test_support::TempDir;

    /// A database file in a fresh temporary directory, removed on drop.
    struct SqliteFixture {
        path: PathBuf,
        _dir: TempDir,
    }

    impl Fixture for SqliteFixture {
        type Backend = SqliteStorage;

        async fn open(&self) -> SqliteStorage {
            SqliteStorage::open(&self.path).await.unwrap()
        }
    }

    async fn fixture() -> SqliteFixture {
        let dir = TempDir::new();
        SqliteFixture {
            path: dir.path().join("coordinator.db"),
            _dir: dir,
        }
    }

    storage_tests!(fixture);

    #[tokio::test]
    async fn first_open_creates_the_state_directory_and_the_database() {
        let dir = TempDir::new();
        let state_dir = dir.path().join("state");
        let path = state_dir.join("coordinator.db");

        let storage = SqliteStorage::open(&path).await.unwrap();
        storage.close().await;

        assert!(path.is_file());
        let mode = std::fs::metadata(&state_dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[tokio::test]
    async fn reopening_applies_no_migration_twice() {
        let fixture = fixture().await;
        fixture.open().await.close().await;

        let storage = fixture.open().await;
        let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
        storage.close().await;
    }

    #[tokio::test]
    async fn user_ids_are_stored_as_hyphenated_text() {
        let fixture = fixture().await;
        let storage = fixture.open().await;
        let user = storage
            .create_user(&Identity::local("owner"), None)
            .await
            .unwrap();

        let (kind, stored): (String, String) = sqlx::query_as("SELECT typeof(id), id FROM users")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert_eq!(kind, "text");
        assert_eq!(stored, user.id.to_string());
        storage.close().await;
    }

    /// Holds every connection the pool may open at once and reads
    /// `journal_mode` and `synchronous` back from each.
    async fn pooled_settings(storage: &SqliteStorage) -> Vec<(String, i64)> {
        let mut held = Vec::new();
        let mut settings = Vec::new();
        for _ in 0..storage.pool.options().get_max_connections() {
            let mut connection = storage.pool.acquire().await.unwrap();
            let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            settings.push((mode, synchronous));
            held.push(connection);
        }
        settings
    }

    /// `PRAGMA synchronous` reads 1 for NORMAL and 2 for FULL.
    const NORMAL: i64 = 1;
    const FULL: i64 = 2;

    #[tokio::test]
    async fn every_connection_uses_write_ahead_logging_and_normal_synchronous() {
        let fixture = fixture().await;
        let storage = fixture.open().await;
        let settings = pooled_settings(&storage).await;
        assert!(settings.len() > 1);
        for setting in settings {
            assert_eq!(setting, ("wal".to_owned(), NORMAL));
        }
        storage.close().await;
    }

    #[tokio::test]
    async fn a_durable_connection_uses_full_synchronous_and_leaves_the_pool() {
        let fixture = fixture().await;
        let storage = fixture.open().await;

        let mut connection = storage.durable_connection().await.unwrap();
        let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        let fullfsync: i64 = sqlx::query_scalar("PRAGMA fullfsync")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!((synchronous, fullfsync), (FULL, 1));
        drop(connection);

        for setting in pooled_settings(&storage).await {
            assert_eq!(setting, ("wal".to_owned(), NORMAL));
        }
        storage.close().await;
    }
}
