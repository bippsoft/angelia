//! Storage for passkeys and their ceremony challenges under ADR 0050.
//!
//! As in [`super::auth`], the trait stores what [`crate::passkey`] computes
//! and checks no signature itself. Every time comes from the caller, and a
//! challenge arrives as the [`TokenHash`] of its base64url text.

use std::net::IpAddr;
use std::time::SystemTime;

use async_trait::async_trait;

use super::{StorageError, TokenHash, User, UserId};

#[cfg(test)]
pub(crate) mod conformance;

/// What a challenge was issued for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengePurpose {
    /// Adding a passkey to this user.
    Registration(UserId),
    /// Logging in, where the passkey names the user.
    Authentication,
}

impl ChallengePurpose {
    pub(crate) fn column(self) -> &'static str {
        match self {
            Self::Registration(_) => "registration",
            Self::Authentication => "authentication",
        }
    }

    pub(crate) fn user(self) -> Option<UserId> {
        match self {
            Self::Registration(user) => Some(user),
            Self::Authentication => None,
        }
    }

    /// The purpose a stored row names. A row the schema admits always decodes.
    pub(crate) fn from_row(purpose: &str, user: Option<UserId>) -> Result<Self, StorageError> {
        match (purpose, user) {
            ("registration", Some(user)) => Ok(Self::Registration(user)),
            ("authentication", None) => Ok(Self::Authentication),
            _ => Err(StorageError::Query(sqlx::Error::Decode(
                "a passkey challenge row has an unknown purpose".into(),
            ))),
        }
    }
}

/// A challenge pending for one ceremony.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasskeyChallenge {
    pub hash: TokenHash,
    pub purpose: ChallengePurpose,
    pub created_at: SystemTime,
    pub expires_at: SystemTime,
}

/// A registered passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    /// The credential id the authenticator chose, at most 1023 bytes.
    pub credential_id: Vec<u8>,
    pub user: UserId,
    /// The credential public key as a COSE key.
    pub public_key: Vec<u8>,
    /// The signature counter from the last ceremony, 0 for an authenticator
    /// that keeps none.
    pub sign_count: u32,
    pub created_at: SystemTime,
    pub last_used_at: Option<SystemTime>,
}

/// Storage for passkeys and ceremony challenges.
///
/// [`super::Storage`] requires it, so every backend implements it and the
/// shared tests in `passkey::conformance` run against each.
#[async_trait]
pub trait PasskeyStorage: Send + Sync {
    /// Deletes every challenge that has expired at `challenge.created_at`,
    /// then stores `challenge` unless `limit` challenges of its kind are
    /// still pending. Registration and login challenges count apart, so
    /// unauthenticated login requests cannot fill the room registration
    /// needs. Returns whether it was stored.
    ///
    /// Under concurrent calls on Postgres the count can pass `limit` by the
    /// number of callers, so the limit bounds the table and is not exact.
    async fn put_passkey_challenge(
        &self,
        challenge: &PasskeyChallenge,
        limit: u64,
    ) -> Result<bool, StorageError>;

    /// Deletes the challenge whose text hashes to `hash` and returns it when
    /// it had not expired at `now`. Of two concurrent calls with one hash, at
    /// most one returns the challenge.
    async fn take_passkey_challenge(
        &self,
        hash: &TokenHash,
        now: SystemTime,
    ) -> Result<Option<PasskeyChallenge>, StorageError>;

    /// Stores a new passkey and appends its `passkey_registered` event for a
    /// request from `client` in the same transaction, so neither commits
    /// without the other. Fails with [`StorageError::PasskeyExists`] when its
    /// credential id is registered already, and with [`StorageError::Query`]
    /// when the user does not exist or the event cannot be appended.
    async fn add_passkey(&self, passkey: &Passkey, client: IpAddr) -> Result<(), StorageError>;

    /// The passkey with `credential_id` and the user it belongs to.
    async fn passkey(&self, credential_id: &[u8]) -> Result<Option<(User, Passkey)>, StorageError>;

    /// The passkeys of `user`, oldest first.
    async fn passkeys(&self, user: UserId) -> Result<Vec<Passkey>, StorageError>;

    /// Deletes the passkey with `credential_id` when it belongs to `user`, and
    /// appends its `passkey_removed` event for a request from `client` in the
    /// same transaction. Returns whether a passkey was deleted, so another
    /// user's passkey and an unknown id both return `false`, change nothing
    /// and append nothing. A failed append leaves the passkey in place.
    async fn remove_passkey(
        &self,
        user: UserId,
        credential_id: &[u8],
        client: IpAddr,
    ) -> Result<bool, StorageError>;

    /// Records a login with the passkey, storing `sign_count` and `now` as
    /// its last use. It changes nothing and returns `false` unless the
    /// counter advances past the stored one, or both are 0, which is how an
    /// authenticator without a counter reports. A cloned authenticator
    /// therefore fails once the original has signed with a higher count.
    async fn use_passkey(
        &self,
        credential_id: &[u8],
        sign_count: u32,
        now: SystemTime,
    ) -> Result<bool, StorageError>;
}

/// The columns every passkey query selects, in the order of [`PasskeyRow`].
pub(crate) const PASSKEY_COLUMNS: &str = "passkeys.credential_id, passkeys.user_id, \
     passkeys.public_key, passkeys.sign_count, passkeys.created_at, passkeys.last_used_at";

/// A passkey row once the user id is decoded from the backend's form.
pub(crate) type PasskeyRow = (Vec<u8>, uuid::Uuid, Vec<u8>, i64, i64, Option<i64>);

pub(crate) fn passkey_from_row(
    (credential_id, user, public_key, sign_count, created_at, last_used_at): PasskeyRow,
) -> Result<Passkey, StorageError> {
    use super::audit::time_from_micros;
    let sign_count = u32::try_from(sign_count).map_err(|_| {
        StorageError::Query(sqlx::Error::Decode(
            "a passkey's signature counter is out of range".into(),
        ))
    })?;
    Ok(Passkey {
        credential_id,
        user: UserId::from_uuid(user),
        public_key,
        sign_count,
        created_at: time_from_micros(created_at),
        last_used_at: last_used_at.map(time_from_micros),
    })
}

/// Maps the constraint errors of an insert into `passkeys`.
pub(crate) fn passkey_insert_error(error: sqlx::Error) -> StorageError {
    match error.as_database_error() {
        Some(database) if database.is_unique_violation() => StorageError::PasskeyExists,
        _ => StorageError::Query(error),
    }
}
