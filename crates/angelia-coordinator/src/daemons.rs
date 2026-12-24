//! Daemon enrollment under ADR 0045, which covers join tokens, daemon tokens,
//! their rotation and revocation.
//!
//! [`Enrollment`] is what the server calls. It decides token formats and
//! lifetimes, and [`DaemonStorage`](crate::storage::DaemonStorage) stores
//! what it computes and writes the audit events in the same transactions.
//! Every method takes the current time, as [`crate::auth::Accounts`] does.
//!
//! - **Join tokens.** The owner mints one with [`Enrollment::mint_join_token`].
//!   It is `agj_` followed by 32 random bytes, valid for
//!   [`JOIN_TOKEN_LIFETIME`] and usable once.
//! - **Daemon tokens.** [`Enrollment::enroll`] exchanges a join token for a
//!   daemon id in the tenant and a daemon token, `agd_` followed by 32 random
//!   bytes, which does not expire.
//! - **Rotation.** [`Enrollment::rotate`] issues a new daemon token as
//!   pending. The old one keeps working until the daemon first presents the
//!   new one, which then replaces it.
//! - **Revocation.** [`Enrollment::revoke`] marks the daemon revoked and
//!   deletes its tokens.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use secrecy::{ExposeSecret as _, SecretString};

use crate::auth::{generate_token, has_token_shape};
use crate::storage::{
    Daemon, DaemonId, EnrollOutcome, JoinToken, JoinTokenId, NewDaemon, RevokeOutcome, Storage,
    StorageError, TokenHash, User, stored_time,
};
use crate::tenant;

/// How long a join token stays valid after it is minted.
pub const JOIN_TOKEN_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// Prefix of every join token.
pub const JOIN_TOKEN_PREFIX: &str = "agj_";

/// Prefix of every daemon token.
pub const DAEMON_TOKEN_PREFIX: &str = "agd_";

/// Longest daemon name accepted, in bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// A permission an authorization check names, under ADR 0011.
///
/// Until M2 adds roles every authenticated user is the owner and holds every
/// permission, so [`authorize`] grants each one. The checks already name the
/// permission they need, so M2 fills in the lookup without finding call sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// Mint join tokens, list daemons and revoke them.
    ManageDaemons,
    /// Send requests to the tenant's daemons and answer theirs, under ADR 0051.
    UseDaemons,
    /// Create, list and change the tenant's tasks, under ADR 0054.
    ManageTasks,
}

/// Whether `user` holds `permission`.
pub fn authorize(_user: &User, _permission: Permission) -> bool {
    true
}

/// A join token minted by [`Enrollment::mint_join_token`].
#[derive(Debug)]
pub struct IssuedJoinToken {
    /// The token the daemon presents. Only its hash is stored.
    pub token: SecretString,
    pub id: JoinTokenId,
    pub expires_at: SystemTime,
}

/// A daemon enrolled by [`Enrollment::enroll`].
#[derive(Debug)]
pub struct EnrolledDaemon {
    pub daemon: Daemon,
    /// The daemon's first token. Only its hash is stored.
    pub token: SecretString,
}

/// Errors from enrollment. None of them carries a token.
#[derive(Debug, thiserror::Error)]
pub enum EnrollmentError {
    #[error("the join token is unknown or has been used")]
    InvalidJoinToken,

    #[error(
        "the join token has expired. Mint a new one, which is valid for {} minutes",
        JOIN_TOKEN_LIFETIME.as_secs() / 60
    )]
    JoinTokenExpired,

    #[error(
        "a daemon name must be 1 to {MAX_NAME_BYTES} bytes long and hold no control characters"
    )]
    InvalidName,

    #[error("the daemon is unknown or revoked")]
    UnknownDaemon,

    #[error("cannot read the system random number generator: {0}")]
    Random(getrandom::Error),

    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// The enrollment operations over a storage backend.
pub struct Enrollment {
    storage: Arc<dyn Storage>,
}

impl Enrollment {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    /// Mints a join token for `owner`, valid for [`JOIN_TOKEN_LIFETIME`] from `now`.
    pub async fn mint_join_token(
        &self,
        owner: &User,
        now: SystemTime,
    ) -> Result<IssuedJoinToken, EnrollmentError> {
        let token = generate_token(JOIN_TOKEN_PREFIX).map_err(EnrollmentError::Random)?;
        let now = stored_time(now);
        let stored = JoinToken {
            id: JoinTokenId::generate(),
            hash: TokenHash::of(token.expose_secret()),
            created_by: owner.id,
            created_at: now,
            expires_at: now + JOIN_TOKEN_LIFETIME,
        };
        self.storage.create_join_token(&stored).await?;
        Ok(IssuedJoinToken {
            token,
            id: stored.id,
            expires_at: stored.expires_at,
        })
    }

    /// Exchanges a join token for a new daemon in the single tenant and its
    /// first token. A join token of the wrong shape is refused without a query.
    pub async fn enroll(
        &self,
        join_token: &str,
        name: Option<&str>,
        now: SystemTime,
    ) -> Result<EnrolledDaemon, EnrollmentError> {
        if let Some(name) = name
            && (name.is_empty()
                || name.len() > MAX_NAME_BYTES
                || name.chars().any(char::is_control))
        {
            return Err(EnrollmentError::InvalidName);
        }
        if !has_token_shape(join_token, JOIN_TOKEN_PREFIX) {
            return Err(EnrollmentError::InvalidJoinToken);
        }
        let token = generate_token(DAEMON_TOKEN_PREFIX).map_err(EnrollmentError::Random)?;
        let outcome = self
            .storage
            .enroll_daemon(
                &TokenHash::of(join_token),
                now,
                NewDaemon {
                    tenant: tenant::SINGLE_TENANT,
                    name,
                    token: &TokenHash::of(token.expose_secret()),
                },
            )
            .await?;
        match outcome {
            EnrollOutcome::Enrolled(daemon) => Ok(EnrolledDaemon { daemon, token }),
            EnrollOutcome::Unknown => Err(EnrollmentError::InvalidJoinToken),
            EnrollOutcome::Expired => Err(EnrollmentError::JoinTokenExpired),
        }
    }

    /// The unrevoked daemon a token belongs to, or `None` when the token is
    /// malformed, unknown or revoked. Presenting a pending token completes
    /// its rotation.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Daemon>, EnrollmentError> {
        if !has_token_shape(token, DAEMON_TOKEN_PREFIX) {
            return Ok(None);
        }
        Ok(self
            .storage
            .authenticate_daemon(&TokenHash::of(token))
            .await?)
    }

    /// Issues a new token for `daemon` as its pending token, which replaces
    /// any earlier pending one. The current token keeps working until the
    /// daemon presents the new one.
    pub async fn rotate(
        &self,
        daemon: DaemonId,
        now: SystemTime,
    ) -> Result<SecretString, EnrollmentError> {
        let token = generate_token(DAEMON_TOKEN_PREFIX).map_err(EnrollmentError::Random)?;
        let stored = self
            .storage
            .put_pending_daemon_token(daemon, &TokenHash::of(token.expose_secret()), now)
            .await?;
        if stored {
            Ok(token)
        } else {
            Err(EnrollmentError::UnknownDaemon)
        }
    }

    /// Revokes `daemon` on behalf of `by`.
    pub async fn revoke(
        &self,
        daemon: DaemonId,
        by: &User,
        now: SystemTime,
    ) -> Result<RevokeOutcome, EnrollmentError> {
        Ok(self.storage.revoke_daemon(daemon, by.id, now).await?)
    }

    /// Every daemon in enrollment order.
    pub async fn daemons(&self) -> Result<Vec<Daemon>, EnrollmentError> {
        Ok(self.storage.daemons().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Identity, SqliteStorage};
    use crate::test_support::TempDir;

    fn t0() -> SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    struct Harness {
        enrollment: Enrollment,
        owner: User,
        _dir: TempDir,
    }

    async fn harness() -> Harness {
        let dir = TempDir::new();
        let storage: Arc<dyn Storage> = Arc::new(
            SqliteStorage::open(&dir.path().join("coordinator.db"))
                .await
                .unwrap(),
        );
        let owner = storage
            .create_user(&Identity::local("owner"), None)
            .await
            .unwrap();
        Harness {
            enrollment: Enrollment::new(storage),
            owner,
            _dir: dir,
        }
    }

    #[tokio::test]
    async fn a_join_token_enrolls_once_and_the_daemon_token_authenticates() {
        let harness = harness().await;
        let issued = harness
            .enrollment
            .mint_join_token(&harness.owner, t0())
            .await
            .unwrap();
        let join = issued.token.expose_secret();
        assert!(has_token_shape(join, JOIN_TOKEN_PREFIX), "{join}");
        assert_eq!(issued.expires_at, t0() + JOIN_TOKEN_LIFETIME);

        let enrolled = harness
            .enrollment
            .enroll(join, Some("devbox"), t0())
            .await
            .unwrap();
        let token = enrolled.token.expose_secret();
        assert!(has_token_shape(token, DAEMON_TOKEN_PREFIX), "{token}");
        assert_eq!(enrolled.daemon.tenant, tenant::SINGLE_TENANT);
        assert_eq!(enrolled.daemon.enrolled_by, harness.owner.id);
        assert_eq!(
            harness.enrollment.authenticate(token).await.unwrap(),
            Some(enrolled.daemon.clone())
        );

        let again = harness.enrollment.enroll(join, None, t0()).await;
        assert!(
            matches!(again, Err(EnrollmentError::InvalidJoinToken)),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn a_join_token_expires_after_its_lifetime() {
        let harness = harness().await;
        let issued = harness
            .enrollment
            .mint_join_token(&harness.owner, t0())
            .await
            .unwrap();
        let late = t0() + JOIN_TOKEN_LIFETIME;
        let error = harness
            .enrollment
            .enroll(issued.token.expose_secret(), None, late)
            .await
            .unwrap_err();
        assert!(
            matches!(error, EnrollmentError::JoinTokenExpired),
            "{error}"
        );
    }

    #[tokio::test]
    async fn rotation_keeps_one_token_working_throughout() {
        let harness = harness().await;
        let issued = harness
            .enrollment
            .mint_join_token(&harness.owner, t0())
            .await
            .unwrap();
        let enrolled = harness
            .enrollment
            .enroll(issued.token.expose_secret(), None, t0())
            .await
            .unwrap();
        let old = enrolled.token.expose_secret();
        let new = harness
            .enrollment
            .rotate(enrolled.daemon.id, t0())
            .await
            .unwrap();
        let new = new.expose_secret();
        assert_ne!(old, new);
        assert!(
            harness
                .enrollment
                .authenticate(old)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            harness
                .enrollment
                .authenticate(new)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(harness.enrollment.authenticate(old).await.unwrap(), None);
    }

    #[tokio::test]
    async fn revoking_refuses_the_token_and_rotation() {
        let harness = harness().await;
        let issued = harness
            .enrollment
            .mint_join_token(&harness.owner, t0())
            .await
            .unwrap();
        let enrolled = harness
            .enrollment
            .enroll(issued.token.expose_secret(), None, t0())
            .await
            .unwrap();
        let outcome = harness
            .enrollment
            .revoke(enrolled.daemon.id, &harness.owner, t0())
            .await
            .unwrap();
        assert!(matches!(outcome, RevokeOutcome::Revoked(_)), "{outcome:?}");
        assert_eq!(
            harness
                .enrollment
                .authenticate(enrolled.token.expose_secret())
                .await
                .unwrap(),
            None
        );
        let rotated = harness.enrollment.rotate(enrolled.daemon.id, t0()).await;
        assert!(
            matches!(rotated, Err(EnrollmentError::UnknownDaemon)),
            "{rotated:?}"
        );
    }

    #[tokio::test]
    async fn malformed_tokens_and_names_are_refused_without_a_query() {
        let harness = harness().await;
        let issued = harness
            .enrollment
            .mint_join_token(&harness.owner, t0())
            .await
            .unwrap();
        let join = issued.token.expose_secret();
        let session_shaped = format!("ags_{}", &join[4..]);
        for presented in ["", "agj_", session_shaped.as_str()] {
            let refused = harness.enrollment.enroll(presented, None, t0()).await;
            assert!(
                matches!(refused, Err(EnrollmentError::InvalidJoinToken)),
                "{presented:?}"
            );
            assert_eq!(
                harness.enrollment.authenticate(presented).await.unwrap(),
                None
            );
        }
        let long = "x".repeat(MAX_NAME_BYTES + 1);
        for name in ["", "line\nbreak", long.as_str()] {
            let refused = harness.enrollment.enroll(join, Some(name), t0()).await;
            assert!(
                matches!(refused, Err(EnrollmentError::InvalidName)),
                "{name:?}"
            );
        }
        // The refusals left the join token pending.
        harness.enrollment.enroll(join, None, t0()).await.unwrap();
    }
}
