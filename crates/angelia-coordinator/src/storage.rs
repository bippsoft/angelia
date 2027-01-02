//! Coordinator storage under ADR 0010 and ADR 0035, behind the [`Storage`] trait.
//!
//! Each backend keeps plain SQL and its own migration directory, so
//! `migrations/sqlite/` holds the SQLite dialect and `migrations/postgres/`
//! the Postgres one, with the same number naming the same change. Queries are
//! built at run time with `sqlx::query`, and every query is exercised by the
//! shared tests in `conformance`, which each backend runs against a fresh
//! database.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

use crate::config::Database;

mod postgres;
mod sqlite;

#[cfg(test)]
pub(crate) mod conformance;

pub use postgres::PostgresStorage;
pub use sqlite::SqliteStorage;

// The audit log of ADR 0014 has its own trait and module under ADR 0038.
mod audit;
pub use audit::{
    AuditAction, AuditActor, AuditEvent, AuditEventId, AuditLanding, AuditLog, AuditSubject,
};

/// The issuer of the local owner account, which ADR 0011 reserves.
///
/// OpenID Connect requires an issuer to be an `https` URL, so this value can
/// never collide with an OIDC issuer.
pub const LOCAL_ISSUER: &str = "local";

// The local owner account, bootstrap token and sessions under ADR 0039, in
// their own trait so that `Storage` itself stays as it is.
mod auth;

pub use auth::{
    AuthStorage, BootstrapOutcome, BootstrapToken, StoredSession, TokenHash, stored_time,
};

// Join tokens, enrolled daemons and their tokens under ADR 0045, in their
// own trait beside `AuthStorage`.
mod daemon;

pub use daemon::{
    Daemon, DaemonId, DaemonStorage, EnrollOutcome, JoinToken, JoinTokenId, NewDaemon,
    RevokeOutcome,
};

// Passkeys and their ceremony challenges under ADR 0050, in their own trait
// beside `AuthStorage`.
mod passkey;

pub use passkey::{ChallengePurpose, Passkey, PasskeyChallenge, PasskeyStorage};

// Tasks and their lifecycle under ADR 0054, in their own trait beside
// `DaemonStorage`.
mod task;

pub use task::{
    Mover, NewTask, Task, TaskChange, TaskId, TaskStorage, UpdateOutcome, can_move, may_move,
};

// The approval rules of ADR 0019 under ADR 0081, in their own trait beside
// `TaskStorage`.
mod rule;

pub use rule::{NewRule, Rule, RuleScope, RuleStorage, choose};

/// The coordinator's own id for a user, which other tables refer to.
///
/// It is a UUIDv7 that the coordinator generates when it creates the user,
/// so ids sort by creation time and never depend on an identity provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UserId(Uuid);

impl UserId {
    /// A new id for a user about to be created.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

/// The identity a login presents, the `(issuer, subject)` pair of ADR 0011.
///
/// At most one user holds a given identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
}

impl Identity {
    pub fn new(issuer: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            subject: subject.into(),
        }
    }

    /// An identity under [`LOCAL_ISSUER`].
    pub fn local(subject: impl Into<String>) -> Self {
        Self::new(LOCAL_ISSUER, subject)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub identity: Identity,
    /// The name shown in clients. An OIDC user takes it from the `name` claim.
    pub display_name: Option<String>,
}

/// The operations the coordinator needs from a database.
///
/// Every backend gives the same answers to the same calls, which the shared
/// tests in `conformance` check. The audit log is the supertrait [`AuditLog`],
/// the local owner account and sessions are the supertrait [`AuthStorage`],
/// daemon enrollment is the supertrait [`DaemonStorage`], passkeys are the
/// supertrait [`PasskeyStorage`], tasks are the supertrait [`TaskStorage`],
/// and approval rules are the supertrait [`RuleStorage`].
#[async_trait]
pub trait Storage:
    AuditLog + AuthStorage + DaemonStorage + PasskeyStorage + TaskStorage + RuleStorage + Send + Sync
{
    /// Creates a user holding `identity` under a newly generated [`UserId`]
    /// and returns the stored user. Fails with [`StorageError::UserExists`]
    /// when another user holds `identity` and with
    /// [`StorageError::InvalidUser`] when its issuer or subject is empty.
    async fn create_user(
        &self,
        identity: &Identity,
        display_name: Option<&str>,
    ) -> Result<User, StorageError>;

    /// Looks up a user by the coordinator's id.
    async fn user(&self, id: UserId) -> Result<Option<User>, StorageError>;

    /// Looks up the user holding an identity.
    async fn user_by_identity(&self, identity: &Identity) -> Result<Option<User>, StorageError>;

    /// Every user, ordered by issuer and then subject, each compared byte by
    /// byte as UTF-8 so that every backend returns the same order.
    async fn users(&self) -> Result<Vec<User>, StorageError>;

    /// Closes every connection and waits for them to finish.
    async fn close(&self);
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("a user with issuer `{issuer}` and subject `{subject}` already exists", issuer = .0.issuer, subject = .0.subject)]
    UserExists(Identity),

    #[error("a user's issuer and subject must not be empty")]
    InvalidUser,

    #[error("a passkey with this credential id is registered already")]
    PasskeyExists,

    #[error("no daemon of the tenant that is not revoked has this id")]
    UnknownDaemon,

    #[error("no task of the tenant has this id")]
    UnknownTask,

    #[error(
        "an approval rule needs a tool, and a path inside the workspace for a file or a directory"
    )]
    InvalidRule,

    #[error("a task's repository, agent and workspace must not be empty")]
    InvalidTask,

    #[error(
        "a move to `landed` needs the landing it records, no other change takes one, and only a task left in `review` takes a stopped landing"
    )]
    InvalidLanding,

    #[error("cannot create the state directory {}: {source}", path.display())]
    CreateDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot open the SQLite database {}: {source}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        source: sqlx::Error,
    },

    /// The URL carries no password, since the configuration rejects one.
    #[error("cannot open the Postgres database at {url}: {source}")]
    OpenPostgres {
        url: String,
        #[source]
        source: sqlx::Error,
    },

    #[error(
        "`{0}` is set, but the coordinator takes connection settings only from `database.url`. Unset it and put the setting in `database.url`"
    )]
    PostgresEnvironment(&'static str),

    #[error(
        "`database.url` must name {0}, since the coordinator reads no `PG*` environment variable"
    )]
    PostgresUrl(&'static str),

    #[error(
        "the Postgres database uses the `{0}` encoding. Create it with `ENCODING 'UTF8'`, since text is stored and compared as UTF-8"
    )]
    PostgresEncoding(String),

    #[error("cannot apply the database migrations: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("database query failed: {0}")]
    Query(#[from] sqlx::Error),
}

/// Opens the backend the configuration names and applies its migrations.
pub async fn open(database: &Database) -> Result<Arc<dyn Storage>, StorageError> {
    match database {
        Database::Sqlite { path } => Ok(Arc::new(SqliteStorage::open(path).await?)),
        Database::Postgres { url, password } => Ok(Arc::new(
            PostgresStorage::open(url, password.as_ref().map(|password| &password.value)).await?,
        )),
    }
}

/// Maps the constraint errors of an insert into `users` to the trait's errors.
///
/// `sqlx` reports constraint violations with the same kinds for every
/// backend, so each backend's `create_user` shares this mapping. The id is a
/// fresh UUIDv7, so a unique violation comes from the identity.
fn user_insert_error(error: sqlx::Error, identity: &Identity) -> StorageError {
    match error.as_database_error() {
        Some(database) if database.is_unique_violation() => {
            StorageError::UserExists(identity.clone())
        }
        Some(database) if database.is_check_violation() => StorageError::InvalidUser,
        _ => StorageError::Query(error),
    }
}

/// The columns every backend selects for a user, in this order, once the id
/// is decoded from the backend's representation.
type UserRow = (Uuid, String, String, Option<String>);

fn user_from_row((id, issuer, subject, display_name): UserRow) -> User {
    User {
        id: UserId(id),
        identity: Identity { issuer, subject },
        display_name,
    }
}
