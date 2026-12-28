//! The signing requests of ADR 0072, as the coordinator relays and audits
//! them.
//!
//! A daemon sends `signing/request` with its nonce in `routing.request`,
//! and the coordinator passes it to the native clients of the tenant only,
//! which are the connections that authenticated with `Authorization:
//! Bearer` and sent no `Origin`. A browser can do neither on a WebSocket, so
//! the web client never sees a request and cannot answer one. The
//! coordinator refuses a request whose nonce it relayed before, and each
//! daemon may have at most [`SIGNING_REQUESTS`] requests relayed in any
//! [`SIGNING_WINDOW`]. A request beyond the limit is answered to the daemon
//! with an error under its own routing, so the daemon drops it. A replayed
//! nonce gets no answer, since the request first relayed under it stays open.
//!
//! An answer passes to its daemon only when it comes from a native client
//! of the tenant, names a nonce the daemon sent within [`LIFETIME`], and is
//! the first answer to it. The daemon then compares the binding and reports
//! its judgment with `signing/report`, which settles the request.
//!
//! Every check reads `routing` alone, as ADR 0013 asks, except the report,
//! whose receiver is the coordinator. The audit log of ADR 0038 records
//! each relayed request as `signing_requested` by the daemon, each refused
//! request or answer as `signing_rejected` by the daemon or the user, and
//! each settled request as `signing_completed`, `signing_declined` or
//! `signing_rejected` by the user who answered. The subject is the signing
//! request under its nonce.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use angelia_protocol::method::{NotificationMethod as _, SigningReportNotice};
use angelia_protocol::signing::{SigningOutcome, SigningReport};
use angelia_protocol::{
    ClientId, DaemonId, Envelope, ErrorObject, Id, Message, Response, Routing, TenantId, error_code,
};

use super::connections::lock;
use super::{Server, rpc};
use crate::storage::{self, AuditAction, AuditActor, AuditSubject, User, UserId};

/// Signing requests one daemon may have relayed in one window.
pub const SIGNING_REQUESTS: usize = 5;

/// The window [`SIGNING_REQUESTS`] counts over.
pub const SIGNING_WINDOW: Duration = Duration::from_secs(5 * 60);

/// How long a relayed request accepts its answer, which is the time the
/// daemon waits for one.
pub const LIFETIME: Duration = Duration::from_secs(15 * 60);

/// Why the coordinator refused a request or an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the nonce was relayed before")]
    Replayed,
    #[error("the daemon sent too many signing requests")]
    RateLimited,
    #[error("no pending signing request of this daemon has the nonce")]
    Unknown,
    #[error("the signing request was answered before")]
    Answered,
    #[error("only a native client may answer a signing request")]
    NotNative,
}

/// The signing requests this replica relayed within [`LIFETIME`].
#[derive(Debug, Default)]
pub struct SigningRelay {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    requests: HashMap<String, Relayed>,
    /// When each daemon's recent requests were relayed, oldest first.
    sent: HashMap<storage::DaemonId, VecDeque<Instant>>,
}

#[derive(Debug)]
struct Relayed {
    daemon: storage::DaemonId,
    tenant: TenantId,
    at: Instant,
    answered_by: Option<UserId>,
    settled: bool,
}

impl SigningRelay {
    /// Admits the request `nonce` of `daemon` in `tenant` at `now`.
    pub fn admit(
        &self,
        daemon: storage::DaemonId,
        tenant: &TenantId,
        nonce: &str,
        now: Instant,
    ) -> Result<(), Refusal> {
        let mut state = lock(&self.state);
        state
            .requests
            .retain(|_, relayed| now.saturating_duration_since(relayed.at) < LIFETIME);
        state.sent.retain(|_, sent| {
            while sent
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) >= SIGNING_WINDOW)
            {
                sent.pop_front();
            }
            !sent.is_empty()
        });
        if state.requests.contains_key(nonce) {
            return Err(Refusal::Replayed);
        }
        let sent = state.sent.entry(daemon).or_default();
        if sent.len() >= SIGNING_REQUESTS {
            return Err(Refusal::RateLimited);
        }
        sent.push_back(now);
        state.requests.insert(
            nonce.to_owned(),
            Relayed {
                daemon,
                tenant: tenant.clone(),
                at: now,
                answered_by: None,
                settled: false,
            },
        );
        Ok(())
    }

    /// Admits the answer of `user` to `nonce` for `daemon` in `tenant` at
    /// `now`, from a native client or not.
    pub fn answer(
        &self,
        daemon: Option<storage::DaemonId>,
        tenant: &TenantId,
        nonce: &str,
        native: bool,
        user: UserId,
        now: Instant,
    ) -> Result<(), Refusal> {
        let mut state = lock(&self.state);
        let relayed = state
            .requests
            .get_mut(nonce)
            .filter(|relayed| {
                Some(relayed.daemon) == daemon
                    && relayed.tenant == *tenant
                    && now.saturating_duration_since(relayed.at) < LIFETIME
            })
            .ok_or(Refusal::Unknown)?;
        if !native {
            return Err(Refusal::NotNative);
        }
        if relayed.answered_by.is_some() {
            return Err(Refusal::Answered);
        }
        relayed.answered_by = Some(user);
        Ok(())
    }

    /// Settles the request `nonce` of `daemon` and returns the user who
    /// answered it, or `None` for a request this replica did not relay to
    /// `daemon` or settled before.
    pub fn settle(&self, daemon: storage::DaemonId, nonce: &str) -> Option<Option<UserId>> {
        let mut state = lock(&self.state);
        let relayed = state
            .requests
            .get_mut(nonce)
            .filter(|relayed| relayed.daemon == daemon && !relayed.settled)?;
        relayed.settled = true;
        Some(relayed.answered_by)
    }
}

/// Whether `nonce` has the form a daemon draws, 32 lowercase hexadecimal
/// digits, so it can name an audit subject.
fn is_nonce(nonce: &str) -> bool {
    nonce.len() == 32
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn nonce_of(routing: &Routing) -> Option<&str> {
    match &routing.request {
        Some(Id::String(nonce)) if is_nonce(nonce) => Some(nonce),
        _ => None,
    }
}

async fn audit(server: &Server, actor: AuditActor, action: AuditAction, nonce: &str) {
    let subject = AuditSubject::SigningRequest(nonce.to_owned());
    if let Err(error) = server
        .storage
        .append_audit_event(&actor, action, &subject)
        .await
    {
        tracing::error!(%error, nonce, action = action.as_str(), "cannot audit a signing request");
    }
}

/// Relays the `signing/request` in `envelope` from `daemon` of `tenant`.
pub(super) async fn request(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    mut envelope: Envelope,
) {
    let Some(id) = storage::DaemonId::parse(daemon.as_str()) else {
        return;
    };
    let Some(nonce) = nonce_of(&envelope.routing).map(str::to_owned) else {
        tracing::warn!(%daemon, "dropped a signing request without a nonce in `routing.request`");
        return;
    };
    envelope.routing.client = None;
    match server.signing.admit(id, tenant, &nonce, Instant::now()) {
        Ok(()) => {
            audit(
                server,
                AuditActor::Daemon(id),
                AuditAction::SigningRequested,
                &nonce,
            )
            .await;
            tracing::info!(%daemon, nonce, "relayed a signing request");
            server.router.to_signers(&envelope).await;
        }
        Err(refusal) => {
            tracing::warn!(%daemon, nonce, %refusal, "refused a signing request");
            audit(
                server,
                AuditActor::Daemon(id),
                AuditAction::SigningRejected,
                &nonce,
            )
            .await;
            if refusal != Refusal::RateLimited {
                return;
            }
            let error = ErrorObject::new(error_code::INVALID_REQUEST, refusal.to_string());
            let response = Response::error(Some(Id::from(nonce)), error);
            if let Some(answer) = rpc::envelope(envelope.routing, &Message::Response(response)) {
                let _ = server.router.to_daemon(&answer).await;
            }
        }
    }
}

/// Whether the answer to a signing request under `routing`, from the
/// client `client` of `user`, goes on to its daemon.
pub(super) async fn answer(
    server: &Server,
    client: &ClientId,
    user: &User,
    routing: &Routing,
) -> bool {
    let Some(nonce) = nonce_of(routing) else {
        tracing::warn!(%client, "dropped an answer to a signing request without a nonce in `routing.request`");
        return false;
    };
    let daemon = routing
        .daemon
        .as_ref()
        .and_then(|daemon| storage::DaemonId::parse(daemon.as_str()));
    let native = server.client_connections.is_native(client);
    match server.signing.answer(
        daemon,
        &routing.tenant,
        nonce,
        native,
        user.id,
        Instant::now(),
    ) {
        Ok(()) => true,
        Err(refusal) => {
            tracing::warn!(%client, nonce, %refusal, "refused an answer to a signing request");
            audit(
                server,
                AuditActor::User(user.id),
                AuditAction::SigningRejected,
                nonce,
            )
            .await;
            false
        }
    }
}

/// Takes `signing/report` from `daemon` and audits the outcome it names.
pub(super) async fn report(server: &Server, daemon: &DaemonId, envelope: &Envelope) {
    let Some(id) = storage::DaemonId::parse(daemon.as_str()) else {
        return;
    };
    let report: SigningReport = match envelope.frame() {
        Ok(Message::Notification(notification))
            if notification.method == SigningReportNotice::NAME =>
        {
            match rpc::params(notification.params) {
                Ok(report) => report,
                Err(error) => {
                    tracing::warn!(message = %error.message, "dropped a signing report that does not decode");
                    return;
                }
            }
        }
        _ => {
            tracing::warn!("dropped a signing report that is not a `signing/report` notification");
            return;
        }
    };
    let Some(answered_by) = server.signing.settle(id, &report.nonce) else {
        tracing::warn!(%daemon, nonce = %report.nonce, "dropped a report for a signing request this coordinator did not relay or already settled");
        return;
    };
    let action = match report.outcome {
        SigningOutcome::Signed => AuditAction::SigningCompleted,
        SigningOutcome::Declined => AuditAction::SigningDeclined,
        SigningOutcome::Rejected => AuditAction::SigningRejected,
    };
    tracing::info!(%daemon, nonce = %report.nonce, outcome = ?report.outcome, reason = report.reason.as_deref(), "settled a signing request");
    let actor = answered_by.map_or(AuditActor::Daemon(id), AuditActor::User);
    audit(server, actor, action, &report.nonce).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn nonce(index: usize) -> String {
        format!("{index:032x}")
    }

    #[test]
    fn a_nonce_is_relayed_once_and_answered_once_by_a_native_client() {
        let relay = SigningRelay::default();
        let (daemon, other) = (storage::DaemonId::generate(), storage::DaemonId::generate());
        let tenant = TenantId::from("default");
        let user = UserId::generate();
        let now = Instant::now();
        relay.admit(daemon, &tenant, NONCE, now).unwrap();
        assert_eq!(
            relay.admit(daemon, &tenant, NONCE, now),
            Err(Refusal::Replayed)
        );
        assert_eq!(
            relay.admit(other, &tenant, NONCE, now),
            Err(Refusal::Replayed)
        );

        let answer = |daemon, tenant: &str, nonce: &str, native| {
            relay.answer(daemon, &tenant.into(), nonce, native, user, now)
        };
        assert_eq!(
            answer(Some(other), "default", NONCE, true),
            Err(Refusal::Unknown)
        );
        assert_eq!(answer(None, "default", NONCE, true), Err(Refusal::Unknown));
        assert_eq!(
            answer(Some(daemon), "acme", NONCE, true),
            Err(Refusal::Unknown)
        );
        assert_eq!(
            answer(Some(daemon), "default", &nonce(1), true),
            Err(Refusal::Unknown)
        );
        assert_eq!(
            answer(Some(daemon), "default", NONCE, false),
            Err(Refusal::NotNative)
        );
        assert_eq!(answer(Some(daemon), "default", NONCE, true), Ok(()));
        assert_eq!(
            answer(Some(daemon), "default", NONCE, true),
            Err(Refusal::Answered)
        );

        assert_eq!(relay.settle(other, NONCE), None);
        assert_eq!(relay.settle(daemon, NONCE), Some(Some(user)));
        assert_eq!(relay.settle(daemon, NONCE), None);
        // Settling keeps the nonce, so it is not relayed again.
        assert_eq!(
            relay.admit(daemon, &tenant, NONCE, now),
            Err(Refusal::Replayed)
        );
    }

    #[test]
    fn each_daemon_has_its_own_window_of_requests() {
        let relay = SigningRelay::default();
        let (daemon, other) = (storage::DaemonId::generate(), storage::DaemonId::generate());
        let tenant = TenantId::from("default");
        let start = Instant::now();
        for index in 0..SIGNING_REQUESTS {
            relay.admit(daemon, &tenant, &nonce(index), start).unwrap();
        }
        let late = start + SIGNING_WINDOW - Duration::from_secs(1);
        assert_eq!(
            relay.admit(daemon, &tenant, &nonce(100), late),
            Err(Refusal::RateLimited)
        );
        relay.admit(other, &tenant, &nonce(101), late).unwrap();
        relay
            .admit(daemon, &tenant, &nonce(102), start + SIGNING_WINDOW)
            .unwrap();
    }

    #[test]
    fn a_request_expires_after_its_lifetime() {
        let relay = SigningRelay::default();
        let daemon = storage::DaemonId::generate();
        let tenant = TenantId::from("default");
        let start = Instant::now();
        relay.admit(daemon, &tenant, NONCE, start).unwrap();
        let expired = start + LIFETIME;
        assert_eq!(
            relay.answer(
                Some(daemon),
                &tenant,
                NONCE,
                true,
                UserId::generate(),
                expired
            ),
            Err(Refusal::Unknown)
        );
        // Once dropped, the nonce no longer counts as relayed.
        relay.admit(daemon, &tenant, NONCE, expired).unwrap();
    }

    #[test]
    fn a_nonce_is_32_lowercase_hexadecimal_digits() {
        assert!(is_nonce(NONCE));
        assert!(!is_nonce(&NONCE.to_uppercase()));
        assert!(!is_nonce(&NONCE[1..]));
        assert!(!is_nonce(&format!("{}g", &NONCE[1..])));
    }
}
