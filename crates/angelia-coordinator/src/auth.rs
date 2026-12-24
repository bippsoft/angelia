//! The local owner account under ADR 0011 and ADR 0039, which covers the
//! bootstrap token, Argon2id passwords, password login and sessions.
//!
//! [`Accounts`] is what the client server calls. It decides token formats,
//! lifetimes and password rules, and [`AuthStorage`] stores only what it
//! computes. Every method takes the current time, so tests control the clock
//! and every backend judges expiry by the coordinator's clock. Times are
//! rounded to the whole microseconds of ADR 0038 before an expiry is derived,
//! so an expiry returned here equals the one storage reads back.
//!
//! A login, a failed login and a logout each append an audit event under
//! ADR 0038 with the client address the caller resolved. A failed login
//! names neither the user nor the username it presented.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};
use argon2::{Algorithm, Argon2, Params, Version};
use base64ct::{Base64UrlUnpadded, Encoding as _};
use secrecy::{ExposeSecret as _, SecretString};

use crate::secret::{Resolved, SecretOrigin};
use crate::storage::{
    AuditAction, AuditActor, AuditSubject, BootstrapOutcome, BootstrapToken, Identity, Storage,
    StorageError, TokenHash, User, stored_time,
};
use crate::tenant;

/// How long a bootstrap token stays valid after the start that issued it.
pub const BOOTSTRAP_TOKEN_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// How long a session stays valid after login. It is not extended by use.
pub const SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Prefix of a bootstrap token the coordinator generates.
pub const BOOTSTRAP_TOKEN_PREFIX: &str = "agb_";

/// Prefix of every session token.
pub const SESSION_TOKEN_PREFIX: &str = "ags_";

/// Random bytes in a generated token, encoded as unpadded base64url.
const TOKEN_BYTES: usize = 32;

/// Length of the base64url text of [`TOKEN_BYTES`] bytes.
const TOKEN_TEXT_LEN: usize = 43;

/// Shortest bootstrap token accepted from `bootstrapTokenFile`, in bytes.
pub const MIN_BOOTSTRAP_TOKEN_LEN: usize = 32;

/// Shortest password accepted, in Unicode scalar values. NIST SP 800-63B
/// revision 4 requires 15 for a password that is the only factor.
pub const MIN_PASSWORD_CHARS: usize = 15;

/// Longest password accepted, in bytes.
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// The subject of the owner when the bootstrap names none.
pub const DEFAULT_OWNER_SUBJECT: &str = "owner";

/// Argon2id with 64 MiB of memory, 3 passes and 4 lanes, the second
/// recommended option of RFC 9106 section 4, with a 16-byte salt and a 32-byte
/// tag. ADR 0039 gives the reasons.
pub const PASSWORD_PARAMS: Params = match Params::new(64 * 1024, 3, 4, Some(32)) {
    Ok(params) => params,
    Err(_) => panic!("the Argon2id parameters are valid"),
};

/// The bootstrap state the coordinator found or set up at start.
#[derive(Debug)]
pub enum StartBootstrap {
    /// The owner exists, so no token is pending.
    OwnerExists,
    /// The token from `bootstrapTokenFile` is pending until `expires_at`.
    Configured {
        origin: SecretOrigin,
        expires_at: SystemTime,
    },
    /// A generated token is pending until `expires_at`. The caller prints it
    /// once, and nothing keeps it after that.
    Generated {
        token: SecretString,
        expires_at: SystemTime,
    },
}

/// A session issued by [`Accounts::login`].
#[derive(Debug)]
pub struct IssuedSession {
    /// The token the client presents. Only its hash is stored.
    pub token: SecretString,
    pub user: User,
    pub expires_at: SystemTime,
}

/// A valid session found by [`Accounts::session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub user: User,
    /// The server closes a connection that is still open at this time.
    pub expires_at: SystemTime,
}

/// Errors from the account operations. None of them carries a token or a
/// password.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("the owner account already exists, so the bootstrap token can no longer be used")]
    OwnerExists,

    #[error(
        "no bootstrap token is pending. Restart the coordinator while no owner exists to issue one"
    )]
    NoBootstrapToken,

    #[error("the bootstrap token is not the pending one")]
    InvalidBootstrapToken,

    #[error(
        "the bootstrap token has expired. Restart the coordinator to issue a new one, which is valid for {} minutes",
        BOOTSTRAP_TOKEN_LIFETIME.as_secs() / 60
    )]
    BootstrapTokenExpired,

    #[error(
        "the bootstrap token from {origin} is shorter than {MIN_BOOTSTRAP_TOKEN_LEN} bytes. Generate one with `openssl rand -hex 32`"
    )]
    BootstrapTokenTooShort { origin: SecretOrigin },

    #[error("the password must be at least {MIN_PASSWORD_CHARS} characters long")]
    PasswordTooShort,

    #[error("the password must be at most {MAX_PASSWORD_BYTES} bytes long")]
    PasswordTooLong,

    #[error("the username or password is wrong")]
    InvalidCredentials,

    #[error("cannot hash the password: {0}")]
    PasswordHash(argon2::password_hash::Error),

    #[error("cannot read the system random number generator: {0}")]
    Random(getrandom::Error),

    #[error("password hashing stopped: {0}")]
    Blocking(#[from] tokio::task::JoinError),

    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// The account operations over a storage backend.
pub struct Accounts {
    storage: Arc<dyn Storage>,
    params: Params,
    /// A hash of no one's password, verified when a login names no user so
    /// that the answer takes as long as for a wrong password.
    decoy: OnceLock<String>,
}

impl Accounts {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self::with_password_params(storage, PASSWORD_PARAMS)
    }

    /// Uses other Argon2id parameters for new hashes, which tests use to stay fast.
    pub fn with_password_params(storage: Arc<dyn Storage>, params: Params) -> Self {
        Self {
            storage,
            params,
            decoy: OnceLock::new(),
        }
    }

    /// Sets up the bootstrap at start.
    ///
    /// When no owner exists, the configured token, or a generated one when
    /// none is configured, becomes the pending token until
    /// [`BOOTSTRAP_TOKEN_LIFETIME`] from `now`. It replaces any earlier
    /// token, so the token of the latest start is the one that works.
    pub async fn start_bootstrap(
        &self,
        configured: Option<&Resolved<SecretString>>,
        now: SystemTime,
    ) -> Result<StartBootstrap, AuthError> {
        if self.storage.owner_exists().await? {
            return Ok(StartBootstrap::OwnerExists);
        }
        let now = stored_time(now);
        let expires_at = now + BOOTSTRAP_TOKEN_LIFETIME;
        let (hash, state) = match configured {
            Some(resolved) => {
                let token = resolved.value.expose_secret();
                if token.len() < MIN_BOOTSTRAP_TOKEN_LEN {
                    return Err(AuthError::BootstrapTokenTooShort {
                        origin: resolved.origin.clone(),
                    });
                }
                (
                    TokenHash::of(token),
                    StartBootstrap::Configured {
                        origin: resolved.origin.clone(),
                        expires_at,
                    },
                )
            }
            None => {
                let token = generate_token(BOOTSTRAP_TOKEN_PREFIX).map_err(AuthError::Random)?;
                (
                    TokenHash::of(token.expose_secret()),
                    StartBootstrap::Generated { token, expires_at },
                )
            }
        };
        self.storage
            .put_bootstrap_token(&BootstrapToken {
                hash,
                issued_at: now,
                expires_at,
            })
            .await?;
        Ok(state)
    }

    /// Creates the owner under the `local` issuer with `password`, consuming
    /// the pending bootstrap token.
    ///
    /// The token is checked before the password is hashed, so a wrong or
    /// expired token costs no Argon2id run, and checked again in the
    /// transaction that writes the owner.
    pub async fn bootstrap_owner(
        &self,
        token: &SecretString,
        subject: &str,
        display_name: Option<&str>,
        password: &SecretString,
        now: SystemTime,
    ) -> Result<User, AuthError> {
        check_password(password)?;
        let now = stored_time(now);
        let presented = TokenHash::of(token.expose_secret());

        if self.storage.owner_exists().await? {
            return Err(AuthError::OwnerExists);
        }
        match self.storage.bootstrap_token().await? {
            None => return Err(AuthError::NoBootstrapToken),
            Some(pending) if pending.hash != presented => {
                return Err(AuthError::InvalidBootstrapToken);
            }
            Some(pending) if pending.expires_at <= now => {
                return Err(AuthError::BootstrapTokenExpired);
            }
            Some(_) => {}
        }

        let password_hash = self.hash_password(password).await?;
        let outcome = self
            .storage
            .complete_bootstrap(
                &presented,
                now,
                &Identity::local(subject),
                display_name,
                &password_hash,
            )
            .await?;
        match outcome {
            BootstrapOutcome::Completed(user) => Ok(user),
            BootstrapOutcome::OwnerExists => Err(AuthError::OwnerExists),
            BootstrapOutcome::NoToken => Err(AuthError::NoBootstrapToken),
            BootstrapOutcome::Mismatch => Err(AuthError::InvalidBootstrapToken),
            BootstrapOutcome::Expired => Err(AuthError::BootstrapTokenExpired),
        }
    }

    /// Verifies the password of the local user `subject` and issues a session
    /// valid for [`SESSION_LIFETIME`]. Sessions that have expired are deleted.
    ///
    /// The outcome is audited as a request from `client`. The caller takes
    /// the login limits of ADR 0043 first, so they bound the events of
    /// failed logins.
    pub async fn login(
        &self,
        subject: &str,
        password: &SecretString,
        client: IpAddr,
        now: SystemTime,
    ) -> Result<IssuedSession, AuthError> {
        let user = match self.check_password(subject, password).await {
            Ok(user) => user,
            Err(AuthError::InvalidCredentials) => {
                self.audit(
                    &AuditActor::Client,
                    AuditAction::PasswordLoginFailed,
                    client,
                )
                .await?;
                return Err(AuthError::InvalidCredentials);
            }
            Err(other) => return Err(other),
        };
        self.audit(
            &AuditActor::User(user.id),
            AuditAction::PasswordLogin,
            client,
        )
        .await?;
        self.issue_session(user, now).await
    }

    /// Appends an event whose subject is the tenant, for a request from `client`.
    async fn audit(
        &self,
        actor: &AuditActor,
        action: AuditAction,
        client: IpAddr,
    ) -> Result<(), StorageError> {
        let subject = AuditSubject::Tenant(tenant::single_tenant());
        self.storage
            .append_client_audit_event(actor, action, &subject, client)
            .await?;
        Ok(())
    }

    /// The local user `subject` when `password` is theirs. A wrong password
    /// and an unknown user both fail with [`AuthError::InvalidCredentials`]
    /// after one Argon2id run.
    pub async fn check_password(
        &self,
        subject: &str,
        password: &SecretString,
    ) -> Result<User, AuthError> {
        if password.expose_secret().len() > MAX_PASSWORD_BYTES {
            return Err(AuthError::InvalidCredentials);
        }
        let found = self
            .storage
            .local_password(&Identity::local(subject))
            .await?;
        let (user, hash) = match found {
            Some(found) => found,
            None => {
                let decoy = self.decoy_hash().await?;
                let _ = verify_password(password, decoy).await;
                return Err(AuthError::InvalidCredentials);
            }
        };
        if !verify_password(password, hash).await? {
            return Err(AuthError::InvalidCredentials);
        }
        Ok(user)
    }

    /// Issues a session for `user`, whom the caller has authenticated with a
    /// password or a passkey. Sessions that have expired are deleted.
    pub async fn issue_session(
        &self,
        user: User,
        now: SystemTime,
    ) -> Result<IssuedSession, AuthError> {
        self.storage.delete_expired_sessions(now).await?;
        let token = generate_token(SESSION_TOKEN_PREFIX).map_err(AuthError::Random)?;
        let now = stored_time(now);
        let expires_at = now + SESSION_LIFETIME;
        self.storage
            .create_session(
                &TokenHash::of(token.expose_secret()),
                user.id,
                now,
                expires_at,
            )
            .await?;
        Ok(IssuedSession {
            token,
            user,
            expires_at,
        })
    }

    /// The session a client presents, or `None` when the token is malformed,
    /// unknown or expired at `now`.
    pub async fn session(
        &self,
        token: &str,
        now: SystemTime,
    ) -> Result<Option<Session>, AuthError> {
        if !is_session_token(token) {
            return Ok(None);
        }
        let found = self.storage.session(&TokenHash::of(token), now).await?;
        Ok(found.map(|stored| Session {
            user: stored.user,
            expires_at: stored.expires_at,
        }))
    }

    /// Ends a session and returns whether it existed. Ending a session that
    /// was valid at `now` is audited as a request from `client`, and the
    /// event names the session's user.
    pub async fn logout(
        &self,
        token: &str,
        client: IpAddr,
        now: SystemTime,
    ) -> Result<bool, AuthError> {
        if !is_session_token(token) {
            return Ok(false);
        }
        let hash = TokenHash::of(token);
        let valid = self.storage.session(&hash, now).await?;
        // Of two logouts of one session, only the one that deletes it audits.
        let ended = self.storage.delete_session(&hash).await?;
        if let (true, Some(session)) = (ended, valid) {
            let actor = AuditActor::User(session.user.id);
            self.audit(&actor, AuditAction::LoggedOut, client).await?;
        }
        Ok(ended)
    }

    /// Hashes a password off the async threads, since Argon2id runs for
    /// tens of milliseconds and holds 64 MiB.
    async fn hash_password(&self, password: &SecretString) -> Result<String, AuthError> {
        let password = password.clone();
        let params = self.params.clone();
        tokio::task::spawn_blocking(move || {
            Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                .hash_password(password.expose_secret().as_bytes())
                .map(|hash| hash.to_string())
                .map_err(AuthError::PasswordHash)
        })
        .await?
    }

    async fn decoy_hash(&self) -> Result<String, AuthError> {
        if let Some(decoy) = self.decoy.get() {
            return Ok(decoy.clone());
        }
        let random = generate_token("").map_err(AuthError::Random)?;
        let decoy = self.hash_password(&random).await?;
        Ok(self.decoy.get_or_init(|| decoy).clone())
    }
}

/// Verifies `password` against a PHC string with the parameters the string
/// names. `Ok(false)` is a wrong password.
async fn verify_password(password: &SecretString, hash: String) -> Result<bool, AuthError> {
    let password = password.clone();
    tokio::task::spawn_blocking(move || {
        match Argon2::default().verify_password(password.expose_secret().as_bytes(), hash.as_str())
        {
            Ok(()) => Ok(true),
            Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
            Err(error) => Err(AuthError::PasswordHash(error)),
        }
    })
    .await?
}

fn check_password(password: &SecretString) -> Result<(), AuthError> {
    let password = password.expose_secret();
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(AuthError::PasswordTooLong);
    }
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AuthError::PasswordTooShort);
    }
    Ok(())
}

/// `prefix` followed by [`TOKEN_BYTES`] bytes from the system random number
/// generator as unpadded base64url.
pub(crate) fn generate_token(prefix: &str) -> Result<SecretString, getrandom::Error> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)?;
    let mut token = String::with_capacity(prefix.len() + TOKEN_TEXT_LEN);
    token.push_str(prefix);
    token.push_str(&Base64UrlUnpadded::encode_string(&bytes));
    Ok(SecretString::from(token))
}

fn is_session_token(token: &str) -> bool {
    has_token_shape(token, SESSION_TOKEN_PREFIX)
}

/// Whether `token` is `prefix` followed by the text [`generate_token`]
/// writes, so a token of the wrong shape needs no query.
pub(crate) fn has_token_shape(token: &str, prefix: &str) -> bool {
    token.strip_prefix(prefix).is_some_and(|rest| {
        rest.len() == TOKEN_TEXT_LEN
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::storage::SqliteStorage;
    use crate::test_support::TempDir;

    /// The smallest valid parameters, so that unit tests do not each hash with 64 MiB.
    fn fast_params() -> Params {
        Params::new(8, 1, 1, Some(32)).unwrap()
    }

    const PASSWORD: &str = "correct horse battery staple";
    /// The client address the tests log in from.
    const CLIENT: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
    /// A fixed start time in whole seconds.
    fn t0() -> SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    struct Harness {
        accounts: Accounts,
        storage: Arc<dyn Storage>,
        _dir: TempDir,
    }

    async fn harness() -> Harness {
        let dir = TempDir::new();
        let path: PathBuf = dir.path().join("coordinator.db");
        let storage: Arc<dyn Storage> = Arc::new(SqliteStorage::open(&path).await.unwrap());
        Harness {
            accounts: Accounts::with_password_params(Arc::clone(&storage), fast_params()),
            storage,
            _dir: dir,
        }
    }

    fn secret(text: &str) -> SecretString {
        SecretString::from(text.to_owned())
    }

    fn configured(token: &str) -> Resolved<SecretString> {
        Resolved {
            value: secret(token),
            origin: SecretOrigin::Credential(PathBuf::from("/run/credentials/x/bootstrapToken")),
        }
    }

    const FILE_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    async fn bootstrapped(harness: &Harness) -> User {
        harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), t0())
            .await
            .unwrap();
        harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(PASSWORD), t0())
            .await
            .unwrap()
    }

    #[test]
    fn production_parameters_are_argon2id_at_64_mib_3_passes_and_4_lanes() {
        assert_eq!(PASSWORD_PARAMS.m_cost(), 65_536);
        assert_eq!(PASSWORD_PARAMS.t_cost(), 3);
        assert_eq!(PASSWORD_PARAMS.p_cost(), 4);
        assert_eq!(PASSWORD_PARAMS.output_len(), Some(32));
    }

    #[tokio::test]
    async fn production_parameters_produce_an_argon2id_phc_string() {
        let harness = harness().await;
        let accounts = Accounts::new(Arc::clone(&harness.storage));
        let hash = accounts.hash_password(&secret(PASSWORD)).await.unwrap();

        assert!(
            hash.starts_with("$argon2id$v=19$m=65536,t=3,p=4$"),
            "{hash}"
        );
        assert!(!hash.contains(PASSWORD));
        assert!(
            verify_password(&secret(PASSWORD), hash.clone())
                .await
                .unwrap()
        );
        assert!(
            !verify_password(&secret("wrong password!!"), hash)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn generated_bootstrap_token_is_random_and_only_its_hash_is_stored() {
        let harness = harness().await;

        let StartBootstrap::Generated { token, expires_at } =
            harness.accounts.start_bootstrap(None, t0()).await.unwrap()
        else {
            panic!("expected a generated token");
        };
        let token = token.expose_secret().to_owned();

        assert!(token.starts_with(BOOTSTRAP_TOKEN_PREFIX), "{token}");
        assert_eq!(token.len(), BOOTSTRAP_TOKEN_PREFIX.len() + TOKEN_TEXT_LEN);
        assert_eq!(expires_at, t0() + BOOTSTRAP_TOKEN_LIFETIME);
        let stored = harness.storage.bootstrap_token().await.unwrap().unwrap();
        assert_eq!(stored.hash, TokenHash::of(&token));
        assert_eq!(stored.expires_at, expires_at);

        // A second start replaces the token, so only the latest one works.
        let StartBootstrap::Generated { token: second, .. } =
            harness.accounts.start_bootstrap(None, t0()).await.unwrap()
        else {
            panic!("expected a generated token");
        };
        assert_ne!(second.expose_secret(), token);
        let refused = harness
            .accounts
            .bootstrap_owner(&secret(&token), "owner", None, &secret(PASSWORD), t0())
            .await;
        assert!(matches!(refused, Err(AuthError::InvalidBootstrapToken)));
        harness
            .accounts
            .bootstrap_owner(&second, "owner", None, &secret(PASSWORD), t0())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn configured_token_is_used_once_and_then_ignored() {
        let harness = harness().await;
        let state = harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), t0())
            .await
            .unwrap();
        assert!(
            matches!(state, StartBootstrap::Configured { .. }),
            "{state:?}"
        );

        let owner = harness
            .accounts
            .bootstrap_owner(
                &secret(FILE_TOKEN),
                "owner",
                Some("Owner"),
                &secret(PASSWORD),
                t0(),
            )
            .await
            .unwrap();
        assert_eq!(owner.identity, Identity::local("owner"));

        let again = harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(PASSWORD), t0())
            .await;
        assert!(matches!(again, Err(AuthError::OwnerExists)), "{again:?}");

        // A later start finds the owner and arms nothing.
        let state = harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), t0())
            .await
            .unwrap();
        assert!(matches!(state, StartBootstrap::OwnerExists), "{state:?}");
        assert_eq!(harness.storage.bootstrap_token().await.unwrap(), None);
    }

    #[tokio::test]
    async fn short_configured_token_is_refused_without_echoing_it() {
        let harness = harness().await;
        let error = harness
            .accounts
            .start_bootstrap(Some(&configured("short-token")), t0())
            .await
            .unwrap_err();

        assert!(matches!(error, AuthError::BootstrapTokenTooShort { .. }));
        assert!(!error.to_string().contains("short-token"), "{error}");
        assert_eq!(harness.storage.bootstrap_token().await.unwrap(), None);
    }

    #[tokio::test]
    async fn bootstrap_token_expires_after_its_lifetime() {
        let harness = harness().await;
        harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), t0())
            .await
            .unwrap();

        let late = t0() + BOOTSTRAP_TOKEN_LIFETIME;
        let error = harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(PASSWORD), late)
            .await
            .unwrap_err();
        assert!(matches!(error, AuthError::BootstrapTokenExpired), "{error}");

        assert!(!harness.storage.owner_exists().await.unwrap());

        // A later start arms the configured token again, from its own time.
        harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), late)
            .await
            .unwrap();
        harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(PASSWORD), late)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn bootstrap_checks_the_password_rules() {
        let harness = harness().await;
        harness
            .accounts
            .start_bootstrap(Some(&configured(FILE_TOKEN)), t0())
            .await
            .unwrap();

        for (password, short) in [
            ("fourteen chars", true),
            (&"x".repeat(MAX_PASSWORD_BYTES + 1), false),
        ] {
            let error = harness
                .accounts
                .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(password), t0())
                .await
                .unwrap_err();
            if short {
                assert!(matches!(error, AuthError::PasswordTooShort), "{error}");
            } else {
                assert!(matches!(error, AuthError::PasswordTooLong), "{error}");
            }
        }

        // Characters are counted, not bytes. Fourteen `é` are 28 bytes and
        // still too short, and fifteen are enough.
        let fourteen = "é".repeat(MIN_PASSWORD_CHARS - 1);
        let error = harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(&fourteen), t0())
            .await
            .unwrap_err();
        assert!(matches!(error, AuthError::PasswordTooShort), "{error}");
        assert!(!harness.storage.owner_exists().await.unwrap());

        let fifteen = "é".repeat(MIN_PASSWORD_CHARS);
        harness
            .accounts
            .bootstrap_owner(&secret(FILE_TOKEN), "owner", None, &secret(&fifteen), t0())
            .await
            .unwrap();
        harness
            .accounts
            .login("owner", &secret(&fifteen), CLIENT, t0())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn login_issues_a_session_that_validates_until_it_expires() {
        let harness = harness().await;
        let owner = bootstrapped(&harness).await;

        let issued = harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, t0())
            .await
            .unwrap();
        let token = issued.token.expose_secret();
        assert_eq!(issued.user, owner);
        assert_eq!(issued.expires_at, t0() + SESSION_LIFETIME);
        assert!(is_session_token(token), "{token}");

        let session = harness
            .accounts
            .session(token, t0())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.user, owner);
        assert_eq!(session.expires_at, issued.expires_at);

        let just_before = issued.expires_at - Duration::from_secs(1);
        assert!(
            harness
                .accounts
                .session(token, just_before)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            harness
                .accounts
                .session(token, issued.expires_at)
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn an_expiry_from_a_time_inside_a_microsecond_reads_back_equal() {
        let harness = harness().await;
        bootstrapped(&harness).await;
        let now = t0() + Duration::from_nanos(1_500);

        let issued = harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, now)
            .await
            .unwrap();
        assert_eq!(
            issued.expires_at,
            t0() + Duration::from_micros(2) + SESSION_LIFETIME
        );
        let session = harness
            .accounts
            .session(issued.token.expose_secret(), now)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.expires_at, issued.expires_at);
    }

    #[tokio::test]
    async fn login_refuses_wrong_passwords_and_unknown_users_alike() {
        let harness = harness().await;
        bootstrapped(&harness).await;

        for (subject, password) in [
            ("owner", "not the password at all"),
            ("nobody", PASSWORD),
            ("owner", &"x".repeat(MAX_PASSWORD_BYTES + 1)),
        ] {
            let error = harness
                .accounts
                .login(subject, &secret(password), CLIENT, t0())
                .await
                .unwrap_err();
            assert!(matches!(error, AuthError::InvalidCredentials), "{error}");
            assert_eq!(error.to_string(), "the username or password is wrong");
        }
    }

    #[tokio::test]
    async fn logins_failed_logins_and_logouts_are_audited() {
        use AuditAction::{LoggedOut, PasswordLogin, PasswordLoginFailed};
        let harness = harness().await;
        let owner = AuditActor::User(bootstrapped(&harness).await.id);
        let accounts = &harness.accounts;
        let wrong = secret("not the password at all");
        for subject in ["owner", "nobody"] {
            let refused = accounts.login(subject, &wrong, CLIENT, t0()).await;
            assert!(matches!(refused, Err(AuthError::InvalidCredentials)));
        }
        let password = secret(PASSWORD);
        let issued = accounts.login("owner", &password, CLIENT, t0());
        let issued = issued.await.unwrap();
        let token = issued.token.expose_secret();
        let elsewhere: IpAddr = "2001:db8::7".parse().unwrap();
        assert!(accounts.logout(token, elsewhere, t0()).await.unwrap());
        assert!(!accounts.logout(token, elsewhere, t0()).await.unwrap());

        // A session that has expired is deleted without an event.
        let expired = accounts.login("owner", &password, CLIENT, t0());
        let expired = expired.await.unwrap();
        let stale = expired.token.expose_secret();
        let late = expired.expires_at;
        assert!(accounts.logout(stale, CLIENT, late).await.unwrap());

        let tenant = AuditSubject::Tenant(tenant::single_tenant());
        let events = harness.storage.audit_events_for_subject(&tenant).await;
        let events = events.unwrap();
        let seen: Vec<_> = events
            .iter()
            .map(|event| (event.actor.clone(), event.action, event.client))
            .collect();
        let client = Some(CLIENT);
        assert_eq!(
            seen,
            [
                (AuditActor::Client, PasswordLoginFailed, client),
                (AuditActor::Client, PasswordLoginFailed, client),
                (owner.clone(), PasswordLogin, client),
                (owner.clone(), LoggedOut, Some(elsewhere)),
                (owner, PasswordLogin, client),
            ]
        );
        // No event holds a password, the username presented or a token.
        let debug = format!("{events:?}");
        for text in ["not the password", PASSWORD, "nobody", token, stale] {
            assert!(!debug.contains(text), "{text} in {debug}");
        }
    }

    #[tokio::test]
    async fn login_deletes_expired_sessions() {
        let harness = harness().await;
        bootstrapped(&harness).await;
        let first = harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, t0())
            .await
            .unwrap();

        let later = t0() + SESSION_LIFETIME;
        harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, later)
            .await
            .unwrap();

        assert!(
            !harness
                .storage
                .delete_session(&TokenHash::of(first.token.expose_secret()))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn logout_ends_the_session() {
        let harness = harness().await;
        bootstrapped(&harness).await;
        let issued = harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, t0())
            .await
            .unwrap();
        let token = issued.token.expose_secret();

        assert!(harness.accounts.logout(token, CLIENT, t0()).await.unwrap());
        assert!(!harness.accounts.logout(token, CLIENT, t0()).await.unwrap());
        assert_eq!(harness.accounts.session(token, t0()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn malformed_session_tokens_are_none_without_a_query() {
        let harness = harness().await;
        bootstrapped(&harness).await;
        let issued = harness
            .accounts
            .login("owner", &secret(PASSWORD), CLIENT, t0())
            .await
            .unwrap();
        let token = issued.token.expose_secret();

        let bootstrap_shaped = format!("{BOOTSTRAP_TOKEN_PREFIX}{}", &token[4..]);
        let too_long = format!("{token}A");
        let bad_char = format!("{}+", &token[..token.len() - 1]);
        for presented in ["", "ags_", &bootstrap_shaped, &too_long, &bad_char] {
            assert_eq!(
                harness.accounts.session(presented, t0()).await.unwrap(),
                None,
                "{presented:?}"
            );
            assert!(
                !harness
                    .accounts
                    .logout(presented, CLIENT, t0())
                    .await
                    .unwrap()
            );
        }
    }

    #[test]
    fn errors_do_not_carry_secrets() {
        let debug = format!(
            "{:?}",
            IssuedSession {
                token: secret("ags_secret-session-token"),
                user: User {
                    id: crate::storage::UserId::generate(),
                    identity: Identity::local("owner"),
                    display_name: None,
                },
                expires_at: t0(),
            }
        );
        assert!(!debug.contains("secret-session-token"), "{debug}");
    }
}
