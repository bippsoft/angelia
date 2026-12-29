//! The append-only audit log of ADR 0014, under ADR 0038.
//!
//! [`AuditLog`] appends events and reads them back by time, subject or
//! actor. It has no operation that changes or removes an event, and each
//! backend's schema also rejects `UPDATE` and `DELETE` on audit rows, so code
//! that bypasses the trait cannot rewrite the record either.
//!
//! Every backend implements [`AuditLog`], and [`Storage`](super::Storage)
//! requires it, so the coordinator reaches the audit log through the same
//! `Arc<dyn Storage>` as the rest of its storage.

use std::borrow::Cow;
use std::net::IpAddr;
use std::ops::Range;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::approval::RuleId;
use angelia_protocol::session::ItemId;
use angelia_protocol::{TenantId, ThreadId};
use async_trait::async_trait;
use base64ct::{Base64UrlUnpadded, Encoding as _};
use uuid::Uuid;

use super::daemon::{DaemonId, JoinTokenId};
use super::{StorageError, UserId};

#[cfg(test)]
pub(crate) mod conformance;

/// The position of an event in the audit log. Ids increase in append order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AuditEventId(pub(super) i64);

impl AuditEventId {
    pub fn as_i64(&self) -> i64 {
        self.0
    }
}

/// Who acted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuditActor {
    /// A person, by the user id of ADR 0035.
    User(UserId),
    /// An approval rule of ADR 0019 that answered without asking. `owner` is
    /// the user the rule answers for, recorded so the event still names that
    /// user after the rule is revoked.
    Rule { rule: RuleId, owner: UserId },
    /// The coordinator itself.
    Coordinator,
    /// An enrolled daemon of ADR 0045, which is also the event's daemon.
    Daemon(DaemonId),
    /// A client that has not authenticated, such as one whose login
    /// failed. The event's client address is all that names it.
    Client,
}

/// What happened. The set is closed, and each new action needs a migration
/// that adds its name in every backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditAction {
    /// An approval was answered with an allowing option.
    ApprovalAllowed,
    /// An approval was answered with a rejecting option.
    ApprovalRejected,
    /// A signing request was sent to the user's signing device.
    SigningRequested,
    /// The signing device returned a signature for the request.
    SigningCompleted,
    /// The user declined to sign the request.
    SigningDeclined,
    /// A signed commit was fast-forwarded onto its target branch.
    Landed,
    /// The owner minted a join token for a daemon.
    JoinTokenCreated,
    /// A daemon exchanged a join token for its id and first token.
    DaemonEnrolled,
    /// A daemon's new token replaced its earlier one.
    DaemonTokenRotated,
    /// The owner revoked a daemon.
    DaemonRevoked,
    /// A user logged in with a password.
    PasswordLogin,
    /// A password login was refused after its password was checked.
    PasswordLoginFailed,
    /// A user logged in with a passkey.
    PasskeyLogin,
    /// A passkey login was refused after it passed the login limits.
    PasskeyLoginFailed,
    /// A user ended a session.
    LoggedOut,
    /// A user added a passkey.
    PasskeyRegistered,
    /// A user removed a passkey.
    PasskeyRemoved,
    /// A signing request or an answer to one was refused, since it replayed
    /// a nonce, came too often, came from a client that cannot sign, or
    /// altered the binding of ADR 0072.
    SigningRejected,
    /// A user's answer with a scope other than `once` became an approval rule.
    RuleCreated,
    /// A user revoked an approval rule.
    RuleRevoked,
}

impl AuditAction {
    /// Every action, so the shared tests can check that each backend stores each one.
    pub const ALL: [AuditAction; 20] = [
        AuditAction::ApprovalAllowed,
        AuditAction::ApprovalRejected,
        AuditAction::SigningRequested,
        AuditAction::SigningCompleted,
        AuditAction::SigningDeclined,
        AuditAction::Landed,
        AuditAction::JoinTokenCreated,
        AuditAction::DaemonEnrolled,
        AuditAction::DaemonTokenRotated,
        AuditAction::DaemonRevoked,
        AuditAction::PasswordLogin,
        AuditAction::PasswordLoginFailed,
        AuditAction::PasskeyLogin,
        AuditAction::PasskeyLoginFailed,
        AuditAction::LoggedOut,
        AuditAction::PasskeyRegistered,
        AuditAction::PasskeyRemoved,
        AuditAction::SigningRejected,
        AuditAction::RuleCreated,
        AuditAction::RuleRevoked,
    ];

    /// The name stored in the database.
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditAction::ApprovalAllowed => "approval_allowed",
            AuditAction::ApprovalRejected => "approval_rejected",
            AuditAction::SigningRequested => "signing_requested",
            AuditAction::SigningCompleted => "signing_completed",
            AuditAction::SigningDeclined => "signing_declined",
            AuditAction::Landed => "landed",
            AuditAction::JoinTokenCreated => "join_token_created",
            AuditAction::DaemonEnrolled => "daemon_enrolled",
            AuditAction::DaemonTokenRotated => "daemon_token_rotated",
            AuditAction::DaemonRevoked => "daemon_revoked",
            AuditAction::PasswordLogin => "password_login",
            AuditAction::PasswordLoginFailed => "password_login_failed",
            AuditAction::PasskeyLogin => "passkey_login",
            AuditAction::PasskeyLoginFailed => "passkey_login_failed",
            AuditAction::LoggedOut => "logged_out",
            AuditAction::PasskeyRegistered => "passkey_registered",
            AuditAction::PasskeyRemoved => "passkey_removed",
            AuditAction::SigningRejected => "signing_rejected",
            AuditAction::RuleCreated => "rule_created",
            AuditAction::RuleRevoked => "rule_revoked",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "approval_allowed" => AuditAction::ApprovalAllowed,
            "approval_rejected" => AuditAction::ApprovalRejected,
            "signing_requested" => AuditAction::SigningRequested,
            "signing_completed" => AuditAction::SigningCompleted,
            "signing_declined" => AuditAction::SigningDeclined,
            "landed" => AuditAction::Landed,
            "join_token_created" => AuditAction::JoinTokenCreated,
            "daemon_enrolled" => AuditAction::DaemonEnrolled,
            "daemon_token_rotated" => AuditAction::DaemonTokenRotated,
            "daemon_revoked" => AuditAction::DaemonRevoked,
            "password_login" => AuditAction::PasswordLogin,
            "password_login_failed" => AuditAction::PasswordLoginFailed,
            "passkey_login" => AuditAction::PasskeyLogin,
            "passkey_login_failed" => AuditAction::PasskeyLoginFailed,
            "logged_out" => AuditAction::LoggedOut,
            "passkey_registered" => AuditAction::PasskeyRegistered,
            "passkey_removed" => AuditAction::PasskeyRemoved,
            "signing_rejected" => AuditAction::SigningRejected,
            "rule_created" => AuditAction::RuleCreated,
            "rule_revoked" => AuditAction::RuleRevoked,
            _ => return None,
        })
    }
}

/// The object an event affects.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuditSubject {
    /// A tool approval, by its item within its thread.
    Approval { thread: ThreadId, item: ItemId },
    /// A signing request of ADR 0020, by its id.
    SigningRequest(String),
    /// A task, by its id.
    Task(String),
    /// An enrolled daemon, which is also the event's daemon.
    Daemon(DaemonId),
    /// A join token, by the id it keeps in the log after it is used.
    JoinToken(JoinTokenId),
    /// A tenant, which password logins, failed logins and logouts name.
    Tenant(TenantId),
    /// A passkey of ADR 0050, by its credential id. The log stores the id
    /// in unpadded base64url, and only for a passkey the coordinator holds.
    Passkey(Vec<u8>),
    /// An approval rule of ADR 0019, by its id, which stays in the log after
    /// the rule is revoked.
    Rule(RuleId),
}

/// One row of the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub id: AuditEventId,
    /// When the coordinator appended the event, in whole microseconds.
    pub recorded_at: SystemTime,
    pub actor: AuditActor,
    pub action: AuditAction,
    pub subject: AuditSubject,
    /// The daemon the event concerns, which a daemon actor or a daemon
    /// subject names. ADR 0014 asks each row to name it.
    pub daemon: Option<DaemonId>,
    /// The client address of the request the event came from, after the
    /// trusted proxy rules of ADR 0043. A client actor always has one.
    pub client: Option<IpAddr>,
    /// What a `landed` event landed. No other action carries one.
    pub landing: Option<AuditLanding>,
}

/// A landing as its daemon reported it under ADR 0076, which a `landed`
/// event records beside its task.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AuditLanding {
    /// The daemon's id of the repository whose remote received the commit.
    pub repository: String,
    /// The branch the landing fast-forwarded, as a full ref.
    pub target: String,
    /// The full id of the landed commit.
    pub commit: String,
    /// The fingerprint of the primary key whose signature the daemon verified.
    pub signer: String,
}

/// Appends audit events and reads them back. Nothing here changes or removes an event.
///
/// Every read returns events in append order, which is the order of their ids.
#[async_trait]
pub trait AuditLog: Send + Sync {
    /// Appends an event stamped with the current time and returns it as stored.
    ///
    /// Fails with a foreign key violation in [`StorageError::Query`] when the
    /// actor names a user that does not exist, and with a check violation
    /// when an id in the actor or subject is empty, when a daemon actor
    /// and a daemon subject name different daemons, or when the actor is
    /// [`AuditActor::Client`], which needs a client address.
    async fn append_audit_event(
        &self,
        actor: &AuditActor,
        action: AuditAction,
        subject: &AuditSubject,
    ) -> Result<AuditEvent, StorageError>;

    /// Appends an event for a request from `client`, as
    /// [`append_audit_event`](Self::append_audit_event) does. An IPv4-mapped
    /// IPv6 address is stored as its IPv4 address.
    async fn append_client_audit_event(
        &self,
        actor: &AuditActor,
        action: AuditAction,
        subject: &AuditSubject,
        client: IpAddr,
    ) -> Result<AuditEvent, StorageError>;

    /// Events recorded at or after `range.start` and before `range.end`.
    async fn audit_events_between(
        &self,
        range: Range<SystemTime>,
    ) -> Result<Vec<AuditEvent>, StorageError>;

    /// Events whose subject equals `subject`.
    async fn audit_events_for_subject(
        &self,
        subject: &AuditSubject,
    ) -> Result<Vec<AuditEvent>, StorageError>;

    /// Events whose actor equals `actor`. A rule actor matches on both the
    /// rule and its owner, and a user actor does not match that user's rules.
    async fn audit_events_by_actor(
        &self,
        actor: &AuditActor,
    ) -> Result<Vec<AuditEvent>, StorageError>;

    /// Events whose daemon is `daemon`, whether it acted or was acted on.
    async fn audit_events_for_daemon(
        &self,
        daemon: DaemonId,
    ) -> Result<Vec<AuditEvent>, StorageError>;
}

/// The daemon an event concerns. A daemon actor names it first, so an
/// event whose subject names another daemon fails the table check.
pub(super) fn event_daemon(actor: &AuditActor, subject: &AuditSubject) -> Option<DaemonId> {
    match (actor, subject) {
        (AuditActor::Daemon(daemon), _) | (_, AuditSubject::Daemon(daemon)) => Some(*daemon),
        _ => None,
    }
}

/// The actor as the columns `actor_kind`, `actor_user_id` and `actor_rule_id`.
pub(super) struct ActorColumns<'a> {
    pub kind: &'static str,
    pub user_id: Option<Uuid>,
    pub rule_id: Option<&'a str>,
}

impl<'a> From<&'a AuditActor> for ActorColumns<'a> {
    fn from(actor: &'a AuditActor) -> Self {
        match actor {
            AuditActor::User(user) => Self {
                kind: "user",
                user_id: Some(user.as_uuid()),
                rule_id: None,
            },
            AuditActor::Rule { rule, owner } => Self {
                kind: "rule",
                user_id: Some(owner.as_uuid()),
                rule_id: Some(rule.as_str()),
            },
            AuditActor::Coordinator => Self {
                kind: "coordinator",
                user_id: None,
                rule_id: None,
            },
            AuditActor::Daemon(_) => Self {
                kind: "daemon",
                user_id: None,
                rule_id: None,
            },
            AuditActor::Client => Self {
                kind: "client",
                user_id: None,
                rule_id: None,
            },
        }
    }
}

/// The subject as the columns `subject_kind`, `subject_id` and `subject_thread`.
pub(super) struct SubjectColumns<'a> {
    pub kind: &'static str,
    pub id: Cow<'a, str>,
    pub thread: Option<&'a str>,
}

impl<'a> From<&'a AuditSubject> for SubjectColumns<'a> {
    fn from(subject: &'a AuditSubject) -> Self {
        match subject {
            AuditSubject::Approval { thread, item } => Self {
                kind: "approval",
                id: Cow::Borrowed(item.as_str()),
                thread: Some(thread.as_str()),
            },
            AuditSubject::SigningRequest(id) => Self {
                kind: "signing_request",
                id: Cow::Borrowed(id),
                thread: None,
            },
            AuditSubject::Task(id) => Self {
                kind: "task",
                id: Cow::Borrowed(id),
                thread: None,
            },
            AuditSubject::Daemon(id) => Self {
                kind: "daemon",
                id: Cow::Owned(id.to_string()),
                thread: None,
            },
            AuditSubject::JoinToken(id) => Self {
                kind: "join_token",
                id: Cow::Owned(id.to_string()),
                thread: None,
            },
            AuditSubject::Tenant(id) => Self {
                kind: "tenant",
                id: Cow::Borrowed(id.as_str()),
                thread: None,
            },
            AuditSubject::Passkey(id) => Self {
                kind: "passkey",
                id: Cow::Owned(Base64UrlUnpadded::encode_string(id)),
                thread: None,
            },
            AuditSubject::Rule(id) => Self {
                kind: "rule",
                id: Cow::Borrowed(id.as_str()),
                thread: None,
            },
        }
    }
}

impl AuditLanding {
    /// The columns `landing_repository`, `landing_target`, `landing_commit`
    /// and `landing_signer` of an event with `landing`, all NULL without one.
    pub(super) fn columns(
        landing: Option<&AuditLanding>,
    ) -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        match landing {
            Some(landing) => (
                Some(landing.repository.clone()),
                Some(landing.target.clone()),
                Some(landing.commit.clone()),
                Some(landing.signer.clone()),
            ),
            None => (None, None, None, None),
        }
    }
}

/// The columns every backend selects for an event, in this order, once the
/// user id is decoded from the backend's representation.
pub(super) type AuditRow = (
    i64,
    i64,
    String,
    Option<Uuid>,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

pub(super) fn audit_event_from_row(
    (
        id,
        recorded_at,
        actor_kind,
        user_id,
        rule_id,
        action,
        subject_kind,
        subject_id,
        thread,
        daemon,
        client,
        landing_repository,
        landing_target,
        landing_commit,
        landing_signer,
    ): AuditRow,
) -> Result<AuditEvent, StorageError> {
    let landing = match (
        landing_repository,
        landing_target,
        landing_commit,
        landing_signer,
    ) {
        (Some(repository), Some(target), Some(commit), Some(signer)) => Some(AuditLanding {
            repository,
            target,
            commit,
            signer,
        }),
        (None, None, None, None) => None,
        _ => return Err(undecodable("landing of a partial audit row".to_owned())),
    };
    let daemon = daemon.map(DaemonId::from_uuid);
    let client = match client {
        Some(text) => Some(
            text.parse()
                .map_err(|_| undecodable(format!("client address `{text}`")))?,
        ),
        None => None,
    };
    let actor = match (actor_kind.as_str(), user_id, rule_id, daemon) {
        ("user", Some(user), None, _) => AuditActor::User(UserId::from_uuid(user)),
        ("rule", Some(owner), Some(rule), _) => AuditActor::Rule {
            rule: RuleId(rule),
            owner: UserId::from_uuid(owner),
        },
        ("coordinator", None, None, _) => AuditActor::Coordinator,
        ("daemon", None, None, Some(daemon)) => AuditActor::Daemon(daemon),
        ("client", None, None, _) if client.is_some() => AuditActor::Client,
        _ => return Err(undecodable(format!("audit actor of kind `{actor_kind}`"))),
    };
    let action = AuditAction::from_name(&action)
        .ok_or_else(|| undecodable(format!("audit action `{action}`")))?;
    let subject = match (subject_kind.as_str(), thread) {
        ("approval", Some(thread)) => AuditSubject::Approval {
            thread: ThreadId(thread),
            item: ItemId(subject_id),
        },
        ("signing_request", None) => AuditSubject::SigningRequest(subject_id),
        ("task", None) => AuditSubject::Task(subject_id),
        ("daemon", None) => AuditSubject::Daemon(
            DaemonId::parse(&subject_id)
                .ok_or_else(|| undecodable(format!("audit subject daemon `{subject_id}`")))?,
        ),
        ("join_token", None) => AuditSubject::JoinToken(
            JoinTokenId::parse(&subject_id)
                .ok_or_else(|| undecodable(format!("audit subject join token `{subject_id}`")))?,
        ),
        ("tenant", None) => AuditSubject::Tenant(TenantId(subject_id)),
        ("rule", None) => AuditSubject::Rule(RuleId(subject_id)),
        ("passkey", None) => AuditSubject::Passkey(
            Base64UrlUnpadded::decode_vec(&subject_id)
                .map_err(|_| undecodable(format!("audit subject passkey `{subject_id}`")))?,
        ),
        _ => {
            return Err(undecodable(format!(
                "audit subject of kind `{subject_kind}`"
            )));
        }
    };
    Ok(AuditEvent {
        id: AuditEventId(id),
        recorded_at: time_from_micros(recorded_at),
        actor,
        action,
        subject,
        daemon,
        client,
        landing,
    })
}

/// A row this build cannot represent, such as an action a newer migration added.
pub(super) fn undecodable(what: String) -> StorageError {
    StorageError::Query(sqlx::Error::Decode(
        format!("this coordinator cannot read the {what}").into(),
    ))
}

/// The current time, truncated to what every backend stores.
pub(super) fn now_micros() -> i64 {
    micros_at_or_after(SystemTime::now())
}

/// The smallest whole microsecond since the Unix epoch at or after `time`.
///
/// Stored times are whole microseconds, so a stored time is at or after
/// `time` exactly when it is at or after this value. A range bound converted
/// this way therefore selects the same events as the `SystemTime` it came
/// from.
pub(super) fn micros_at_or_after(time: SystemTime) -> i64 {
    let saturate = |micros: u128| i64::try_from(micros).unwrap_or(i64::MAX);
    match time.duration_since(UNIX_EPOCH) {
        Ok(since) => saturate(since.as_nanos().div_ceil(1_000)),
        Err(before) => -saturate(before.duration().as_nanos() / 1_000),
    }
}

pub(super) fn time_from_micros(micros: i64) -> SystemTime {
    let magnitude = Duration::from_micros(micros.unsigned_abs());
    if micros >= 0 {
        UNIX_EPOCH + magnitude
    } else {
        UNIX_EPOCH - magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_microseconds_round_trip() {
        for micros in [0, 1, 1_766_448_000_123_456, -1, -1_000_001] {
            let time = time_from_micros(micros);
            assert_eq!(micros_at_or_after(time), micros);
        }
    }

    #[test]
    fn a_partial_microsecond_rounds_up() {
        let after = UNIX_EPOCH + Duration::from_nanos(1_500);
        assert_eq!(micros_at_or_after(after), 2);
        let before = UNIX_EPOCH - Duration::from_nanos(1_500);
        assert_eq!(micros_at_or_after(before), -1);
    }

    #[test]
    fn every_action_name_reads_back() {
        for action in AuditAction::ALL {
            assert_eq!(AuditAction::from_name(action.as_str()), Some(action));
        }
        assert_eq!(AuditAction::from_name("deleted"), None);
    }
}
