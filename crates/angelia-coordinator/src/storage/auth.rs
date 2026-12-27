//! Storage for the local owner account, its bootstrap token and login
//! sessions under ADR 0039.
//!
//! The trait stores what [`crate::auth`] computes and decides nothing about
//! passwords or token formats. Every time comes from the caller, so expiry is
//! judged by the coordinator's clock on every backend, and every token
//! arrives as its [`TokenHash`]. Times are a `SystemTime` here and whole
//! microseconds in storage, the convention of ADR 0038, so a time inside a
//! microsecond rounds up. A session therefore expires up to a microsecond
//! early and never late.

use std::fmt;
use std::net::IpAddr;
use std::time::SystemTime;

use async_trait::async_trait;
use sha2::{Digest as _, Sha256};

use super::audit::{micros_at_or_after, time_from_micros};
use super::{Identity, StorageError, User, UserId};

/// `time` as every backend stores it, in whole microseconds and rounded up
/// within a microsecond, under ADR 0038.
///
/// A time computed from the result, such as an expiry a whole number of
/// seconds later, is stored unchanged, so it reads back equal.
pub fn stored_time(time: SystemTime) -> SystemTime {
    time_from_micros(micros_at_or_after(time))
}

/// The SHA-256 digest of a token's text, which is all storage keeps of a token.
///
/// Tokens carry 256 random bits, so a fast unsalted digest is enough to make
/// a copy of the database useless for presenting them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    pub fn of(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for TokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenHash(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        f.write_str("…)")
    }
}

/// The one bootstrap token that may be pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootstrapToken {
    pub hash: TokenHash,
    pub issued_at: SystemTime,
    pub expires_at: SystemTime,
}

/// What [`AuthStorage::complete_bootstrap`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapOutcome {
    /// The token was consumed and the owner created with its password.
    Completed(User),
    /// A local password already exists, so nothing changed.
    OwnerExists,
    /// No token is pending.
    NoToken,
    /// A token is pending and the presented hash is not its hash. The pending
    /// token is kept.
    Mismatch,
    /// The presented token was the pending one and has expired. It is deleted.
    Expired,
}

/// A session row with its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSession {
    pub user: User,
    pub created_at: SystemTime,
    pub expires_at: SystemTime,
}

/// Storage for local passwords, the bootstrap token and sessions.
///
/// [`super::Storage`] requires it, so every backend implements both and the
/// shared tests in `conformance::auth` run against each.
#[async_trait]
pub trait AuthStorage: Send + Sync {
    /// True when any user holds a local password, which is when the owner
    /// account exists.
    async fn owner_exists(&self) -> Result<bool, StorageError>;

    /// Stores `token` as the pending bootstrap token, replacing any earlier one.
    async fn put_bootstrap_token(&self, token: &BootstrapToken) -> Result<(), StorageError>;

    /// The pending bootstrap token, expired or not.
    async fn bootstrap_token(&self) -> Result<Option<BootstrapToken>, StorageError>;

    /// In one transaction, checks that no owner exists and that `presented`
    /// is the pending token and unexpired at `now`, then deletes the token,
    /// creates the user holding `identity` and stores `password_hash` for it.
    ///
    /// Two calls with the same token never both complete. A failure to
    /// create the user, such as [`StorageError::UserExists`], rolls the
    /// whole transaction back and keeps the token.
    async fn complete_bootstrap(
        &self,
        presented: &TokenHash,
        now: SystemTime,
        identity: &Identity,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<BootstrapOutcome, StorageError>;

    /// The user holding `identity` and its password hash, when it has one.
    async fn local_password(
        &self,
        identity: &Identity,
    ) -> Result<Option<(User, String)>, StorageError>;

    /// Stores a session for `user`. Fails with [`StorageError::Query`] when
    /// the user does not exist.
    async fn create_session(
        &self,
        hash: &TokenHash,
        user: UserId,
        created_at: SystemTime,
        expires_at: SystemTime,
    ) -> Result<(), StorageError>;

    /// The session whose token hashes to `hash`, when it exists and expires
    /// after `now`.
    async fn session(
        &self,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<Option<StoredSession>, StorageError>;

    /// Deletes one session and returns whether it existed. When the session
    /// was valid at `now`, its `logged_out` event for a request from `client`
    /// is appended in the same transaction, with the session's user as the
    /// actor and the single tenant as the subject, so neither commits without
    /// the other. An expired session is deleted without an event, and a
    /// failed append leaves the session in place.
    async fn delete_session(
        &self,
        hash: &TokenHash,
        now: SystemTime,
        client: IpAddr,
    ) -> Result<bool, StorageError>;

    /// Deletes every session that has expired at `now` and returns how many.
    async fn delete_expired_sessions(&self, now: SystemTime) -> Result<u64, StorageError>;
}
