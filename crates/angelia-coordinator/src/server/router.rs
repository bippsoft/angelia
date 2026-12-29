//! Routing between clients and daemons, under ADR 0009 and ADR 0051.
//!
//! The coordinator passes a message on by its `routing` object alone and
//! never opens the payload, which M5 encrypts under ADR 0013. The direction
//! of the routing kind decides where a message goes.
//!
//! | From | Kind | Goes to |
//! | --- | --- | --- |
//! | client | `client_to_daemon` | `routing.daemon`, as a request |
//! | client | `daemon_to_client` | `routing.daemon`, as an answer to its request |
//! | daemon | `daemon_to_client` | `routing.client`, or every client of the tenant |
//! | daemon | `client_to_daemon` | `routing.client`, as an answer to its request |
//! | daemon | `daemon_to_coordinator` | the coordinator itself, under ADR 0065 |
//!
//! A `signing/request` from a daemon goes to the native clients of the
//! tenant alone, and an answer to it from a client passes the checks of
//! [`super::signing`] first, under ADR 0072. An answer to an
//! `approval/request` leaves its user with [`super::rules`], which the
//! daemon's `approval/report` names under ADR 0081, and the coordinator
//! answers a daemon's `rule/match` itself.
//!
//! Every message a client sends names the client's tenant, a daemon and a
//! session that holds [`Permission::UseDaemons`]. The coordinator writes
//! `routing.client` on it, so a client cannot answer for another. A message
//! from a daemon names the daemon's own tenant and either its own id or no
//! daemon. A daemon reaches only clients of its tenant, and a client only
//! daemons of its tenant. A message that breaks these rules is refused, and
//! a request among them is answered with an error carrying the id in
//! `routing.request`.
//!
//! A request for a daemon this replica does not hold is answered with
//! [`error_code::DAEMON_UNAVAILABLE`], and so is each request a daemon
//! connection carried and had not answered when it ended. A daemon that
//! reconnects is reachable again at once, so the client sends its next
//! request as before.

use std::sync::Arc;

use angelia_protocol::method::{
    ApprovalDeclinedNotice, ApprovalReportNotice, ApprovalRequest, Direction,
    NotificationMethod as _, RequestMethod as _, RuleMatch, SigningReportNotice, SigningRequest,
};
use angelia_protocol::{ClientId, DaemonId, Envelope, Message, Response, Routing, error_code};
use angelia_protocol::{ErrorObject, TenantId, method};
use async_trait::async_trait;

use super::connections::{ClientConnections, DaemonConnections, NotConnected, Pending, lock};
use super::{Server, rpc};
use crate::daemons::{Permission, authorize};
use crate::storage::{self, User};
use crate::tenant;

/// Delivers envelopes to connections, wherever they are held.
///
/// The in-process [`InProcess`] reaches the connections of one replica. A
/// router across replicas can stand behind the same two methods in M5.
#[async_trait]
pub trait Router: Send + Sync {
    /// Delivers `envelope` to the daemon `routing.daemon` names in
    /// `routing.tenant`, waiting while its queue is full. A request with
    /// `routing.client` and `routing.request` stays pending on the daemon's
    /// connection until the daemon answers it.
    async fn to_daemon(&self, envelope: &Envelope) -> Result<(), NotConnected>;

    /// Delivers `envelope` to the client `routing.client` names in
    /// `routing.tenant`, or to every client of the tenant without it. It
    /// never waits on a client.
    async fn to_clients(&self, envelope: &Envelope);

    /// Delivers `envelope` to every native client of `routing.tenant`, which
    /// the signing requests of ADR 0072 reach alone. It never waits on a
    /// client.
    async fn to_signers(&self, envelope: &Envelope);
}

/// The router over the connections of this replica.
pub struct InProcess {
    pub daemons: Arc<DaemonConnections>,
    pub clients: Arc<ClientConnections>,
}

#[async_trait]
impl Router for InProcess {
    async fn to_daemon(&self, envelope: &Envelope) -> Result<(), NotConnected> {
        let routing = &envelope.routing;
        let daemon = routing
            .daemon
            .as_ref()
            .and_then(|daemon| storage::DaemonId::parse(daemon.as_str()))
            .ok_or(NotConnected)?;
        let awaiting = match (&routing.client, &routing.request) {
            (Some(client), Some(request))
                if method::direction(&routing.kind) == Some(Direction::ClientToDaemon) =>
            {
                Some(((client.clone(), request.clone()), routing.clone()))
            }
            _ => None,
        };
        let text = encode(envelope).ok_or(NotConnected)?;
        self.daemons
            .send_within(&routing.tenant, daemon, awaiting, text)
            .await
    }

    async fn to_clients(&self, envelope: &Envelope) {
        if let Some(text) = encode(envelope) {
            let routing = &envelope.routing;
            self.clients
                .deliver(&routing.tenant, routing.client.as_ref(), &text);
        }
    }

    async fn to_signers(&self, envelope: &Envelope) {
        if let Some(text) = encode(envelope) {
            self.clients.deliver_native(&envelope.routing.tenant, &text);
        }
    }
}

fn encode(envelope: &Envelope) -> Option<String> {
    serde_json::to_string(envelope)
        .inspect_err(|error| tracing::error!(%error, "cannot encode an envelope"))
        .ok()
}

/// Whether the coordinator routes messages of `kind` instead of answering them.
pub(super) fn routes(kind: &str) -> bool {
    matches!(
        method::direction(kind),
        Some(Direction::ClientToDaemon | Direction::DaemonToClient)
    )
}

/// Routes a message from the client `client` of `user`, and returns the
/// answer the coordinator sends back when it refuses a request.
pub(super) async fn from_client(
    server: &Server,
    client: &ClientId,
    user: &User,
    mut envelope: Envelope,
) -> Option<Envelope> {
    let routing = &envelope.routing;
    let refusal = if routing.tenant.as_str() != tenant::SINGLE_TENANT {
        Some((
            error_code::INVALID_REQUEST,
            format!("unknown tenant `{}`", routing.tenant),
        ))
    } else if !authorize(user, Permission::UseDaemons) {
        Some((
            error_code::INVALID_REQUEST,
            "this session may not use daemons".to_owned(),
        ))
    } else if routing.daemon.is_none() {
        Some((
            error_code::INVALID_REQUEST,
            format!("`{}` needs the daemon in `routing.daemon`", routing.kind),
        ))
    } else {
        if routing.kind == SigningRequest::NAME
            && !super::signing::answer(server, client, user, routing).await
        {
            return None;
        }
        if routing.kind == ApprovalRequest::NAME {
            super::rules::answered(server, client, user, routing);
        }
        envelope.routing.client = Some(client.clone());
        match server.router.to_daemon(&envelope).await {
            Ok(()) => None,
            Err(NotConnected) => Some((
                error_code::DAEMON_UNAVAILABLE,
                "the daemon is not connected to this coordinator".to_owned(),
            )),
        }
    };
    let (code, message) = refusal?;
    let routing = Routing {
        tenant: tenant::single_tenant(),
        client: None,
        ..envelope.routing
    };
    tracing::debug!(code, %message, kind = %routing.kind, "refused a routed message");
    // An answer to a daemon's request gets no answer of its own.
    (method::direction(&routing.kind) == Some(Direction::ClientToDaemon))
        .then(|| refusal_envelope(routing, code, message))
        .flatten()
}

/// Routes a message from the daemon `daemon` of `tenant`, whose unanswered
/// requests are `pending`.
pub(super) async fn from_daemon(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    pending: &Pending,
    mut envelope: Envelope,
) {
    let routing = &mut envelope.routing;
    if routing.tenant != *tenant || routing.daemon.as_ref().is_some_and(|named| named != daemon) {
        tracing::warn!(tenant = %routing.tenant, daemon = ?routing.daemon, "refused a message that names another tenant or daemon");
        return;
    }
    routing.daemon = Some(daemon.clone());
    match method::direction(&routing.kind) {
        Some(Direction::DaemonToClient) if routing.kind == SigningRequest::NAME => {
            super::signing::request(server, daemon, tenant, envelope).await;
            return;
        }
        Some(Direction::DaemonToClient) => {}
        // The coordinator is the receiver, so it reads this payload.
        Some(Direction::DaemonToCoordinator) if routing.kind == SigningReportNotice::NAME => {
            super::signing::report(server, daemon, &envelope).await;
            return;
        }
        Some(Direction::DaemonToCoordinator) if routing.kind == RuleMatch::NAME => {
            super::rules::matching(server, daemon, tenant, envelope).await;
            return;
        }
        Some(Direction::DaemonToCoordinator) if routing.kind == ApprovalReportNotice::NAME => {
            super::rules::report(server, daemon, tenant, &envelope).await;
            return;
        }
        Some(Direction::DaemonToCoordinator) if routing.kind == ApprovalDeclinedNotice::NAME => {
            super::rules::declined(server, daemon, tenant, &envelope).await;
            return;
        }
        Some(Direction::DaemonToCoordinator) => {
            super::tasks::report(server, daemon, tenant, &envelope).await;
            return;
        }
        Some(Direction::ClientToDaemon) => {
            let Some(client) = &routing.client else {
                tracing::warn!(kind = %routing.kind, "refused an answer that names no client");
                return;
            };
            if let Some(request) = &routing.request {
                lock(pending).remove(&(client.clone(), request.clone()));
            }
        }
        _ => {
            tracing::debug!(kind = %routing.kind, "ignored a message of a kind no client receives");
            return;
        }
    }
    server.router.to_clients(&envelope).await;
}

/// Answers each request in `pending` for a daemon whose connection ended.
pub(super) async fn daemon_gone(server: &Server, pending: &Pending) {
    let waiting = std::mem::take(&mut *lock(pending));
    for (_, routing) in waiting {
        let message = "the daemon disconnected before it answered".to_owned();
        if let Some(answer) = refusal_envelope(routing, error_code::DAEMON_UNAVAILABLE, message) {
            server.router.to_clients(&answer).await;
        }
    }
}

/// An error answer to the request `routing` describes, with its id from
/// `routing.request`.
fn refusal_envelope(routing: Routing, code: i64, message: String) -> Option<Envelope> {
    let response = Response::error(routing.request.clone(), ErrorObject::new(code, message));
    rpc::envelope(routing, &Message::Response(response))
}
