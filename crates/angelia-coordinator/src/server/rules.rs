//! The approval rules of ADR 0019 as the coordinator stores, applies and
//! audits them, under ADR 0081.
//!
//! - **Answers.** When a client's answer to an `approval/request` passes to
//!   its daemon, the coordinator keeps the user who sent it under the
//!   daemon, the client and `routing.request`, reading the routing alone.
//! - **Reports.** The daemon sends `approval/report` for each answer it took
//!   from a user. The coordinator takes the user it kept for that answer,
//!   writes `approval_allowed` or `approval_rejected` by that user, and for
//!   a `task` or `repository` scope stores a rule for that user, which
//!   writes `rule_created`. A report whose answer the coordinator did not
//!   see pass is dropped, so a daemon cannot make a rule in a user's name.
//! - **Declines.** The daemon sends `approval/declined` for each call it
//!   declined without asking, as Plan only does under ADR 0080. The
//!   coordinator writes `approval_rejected` with the daemon as the actor,
//!   so the actor tells it apart from a user's rejection, and stores no
//!   rule.
//! - **Matches.** Before it asks, the daemon sends `rule/match`. The
//!   coordinator finds the rule that answers the call in the task and
//!   writes the answer by that rule to the audit log in the same
//!   transaction, then returns the rule. A failed write is an error answer,
//!   and the daemon then asks the user.
//! - **Clients.** `rule/list` returns the tenant's rules, and `rule/revoke`
//!   removes one and writes `rule_revoked` by the user, or answers
//!   [`error_code::RULE_UNKNOWN`].
//!
//! A message about a task of another daemon is refused, as for
//! `task/report`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use angelia_protocol::approval::{
    ApprovalDeclined, ApprovalReport, RuleEffect, RuleListParams, RuleListResult, RuleMatchParams,
    RuleMatchResult, RuleRevokeParams,
};
use angelia_protocol::method::{
    ApprovalDeclinedNotice, ApprovalReportNotice, NotificationMethod as _, RequestMethod as _,
    RuleList, RuleMatch, RuleRevoke,
};
use angelia_protocol::{
    ClientId, DaemonId, Envelope, ErrorObject, Id, Message, Response, Routing, TenantId, error_code,
};
use serde_json::Value;

use super::connections::lock;
use super::{Server, rpc};
use crate::daemons::{Permission, authorize};
use crate::storage::{
    self, AuditAction, AuditActor, AuditSubject, NewRule, RuleScope, User, UserId,
};

/// How long the coordinator keeps the user of an answer for the daemon's
/// report, which the daemon sends once the answer reaches it.
pub const ANSWER_LIFETIME: Duration = Duration::from_secs(10 * 60);

type AnswerKey = (storage::DaemonId, ClientId, Id);

/// The users of the answers to approval requests this replica passed on.
#[derive(Debug, Default)]
pub struct Answers {
    answers: Mutex<HashMap<AnswerKey, (UserId, Instant)>>,
}

impl Answers {
    /// Keeps `user` as the sender of the answer from `client` to the
    /// request `request` of `daemon`. A second answer from the same client
    /// keeps the first.
    pub fn answered(
        &self,
        daemon: storage::DaemonId,
        client: ClientId,
        request: Id,
        user: UserId,
        now: Instant,
    ) {
        let mut answers = lock(&self.answers);
        answers.retain(|_, (_, at)| now.saturating_duration_since(*at) < ANSWER_LIFETIME);
        answers
            .entry((daemon, client, request))
            .or_insert((user, now));
    }

    /// Takes the user of the answer the daemon reports, once.
    pub fn take(&self, daemon: storage::DaemonId, client: ClientId, request: Id) -> Option<UserId> {
        lock(&self.answers)
            .remove(&(daemon, client, request))
            .map(|(user, _)| user)
    }
}

/// Keeps the user of a client's answer to an `approval/request` under
/// `routing`, before it passes to its daemon.
pub(super) fn answered(server: &Server, client: &ClientId, user: &User, routing: &Routing) {
    let daemon = routing
        .daemon
        .as_ref()
        .and_then(|daemon| storage::DaemonId::parse(daemon.as_str()));
    if let (Some(daemon), Some(request)) = (daemon, &routing.request) {
        server.answers.answered(
            daemon,
            client.clone(),
            request.clone(),
            user.id,
            Instant::now(),
        );
    }
}

/// Whether `method` is a rule method a client calls on the coordinator.
pub(super) fn handles(method: &str) -> bool {
    matches!(method, RuleList::NAME | RuleRevoke::NAME)
}

/// Runs a rule request from `user` and returns the answer.
pub(super) async fn call(server: &Server, user: &User, call: rpc::Call) -> Option<Envelope> {
    let rpc::Call {
        routing,
        request,
        span,
    } = call;
    let tenant = &routing.tenant;
    let result = if authorize(user, Permission::UseDaemons) {
        match request.method.as_str() {
            RuleList::NAME => list(server, tenant, request.params).await,
            RuleRevoke::NAME => revoke(server, user, tenant, request.params).await,
            method => Err(ErrorObject::new(
                error_code::METHOD_NOT_FOUND,
                format!("the method `{method}` is not available on this coordinator"),
            )),
        }
    } else {
        Err(ErrorObject::new(
            error_code::INVALID_REQUEST,
            "this session may not manage approval rules",
        ))
    };
    let response = match result {
        Ok(result) => Response::result(request.id, result),
        Err(error) => Response::error(Some(request.id), error),
    };
    rpc::reply_envelope(routing, response, Some(&span))
}

async fn list(
    server: &Server,
    tenant: &TenantId,
    params: Option<angelia_protocol::Params>,
) -> Result<Value, ErrorObject> {
    let _: RuleListParams = rpc::params(params)?;
    let rules = server
        .storage
        .rules(tenant.as_str())
        .await
        .map_err(|error| internal(&error))?;
    let rules = rules.iter().map(storage::Rule::to_protocol).collect();
    serde_json::to_value(RuleListResult { rules }).map_err(|error| internal(&error))
}

async fn revoke(
    server: &Server,
    user: &User,
    tenant: &TenantId,
    params: Option<angelia_protocol::Params>,
) -> Result<Value, ErrorObject> {
    let params: RuleRevokeParams = rpc::params(params)?;
    match server
        .storage
        .revoke_rule(tenant.as_str(), &params.rule, user.id)
        .await
    {
        Ok(Some(rule)) => {
            tracing::info!(rule = %rule.id.as_str(), user = %user.id, "revoked an approval rule");
            Ok(Value::Null)
        }
        Ok(None) => Err(ErrorObject::new(
            error_code::RULE_UNKNOWN,
            "no approval rule of this tenant has this id",
        )),
        Err(error) => Err(internal(&error)),
    }
}

/// The task of `tenant` that `task` names, when it belongs to `daemon`.
async fn task_of(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    task: &str,
) -> Option<storage::TaskId> {
    let id = storage::TaskId::parse(task)?;
    match server.storage.task(tenant.as_str(), id).await {
        Ok(Some(task)) if task.daemon.to_string() == daemon.as_str() => Some(id),
        Ok(_) => None,
        Err(error) => {
            tracing::error!(%error, "cannot read the task of an approval");
            None
        }
    }
}

/// Answers the `rule/match` in `envelope` from `daemon` of `tenant`.
pub(super) async fn matching(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    envelope: Envelope,
) {
    let request = match envelope.frame() {
        Ok(Message::Request(request)) if request.method == RuleMatch::NAME => request,
        _ => {
            tracing::warn!("dropped a `rule/match` that is not a request");
            return;
        }
    };
    let id = request.id.clone();
    let result = match rpc::params::<RuleMatchParams>(request.params) {
        Ok(params) => match task_of(server, daemon, tenant, params.task.as_str()).await {
            Some(task) => server
                .storage
                .answer_with_rule(tenant.as_str(), task, &params.item, &params.call)
                .await
                .map(|found| {
                    if let Some((rule, event)) = &found {
                        tracing::info!(
                            rule = %rule.id.as_str(),
                            %task,
                            item = %params.item.as_str(),
                            action = event.action.as_str(),
                            "an approval rule answered a call",
                        );
                    }
                    RuleMatchResult {
                        rule: found.map(|(rule, _)| rule.to_protocol()),
                    }
                })
                .map_err(|error| internal(&error)),
            None => Err(ErrorObject::new(
                error_code::INVALID_PARAMS,
                "the task is not one of this daemon's",
            )),
        },
        Err(error) => Err(error),
    };
    let response = match result
        .and_then(|result| serde_json::to_value(result).map_err(|error| internal(&error)))
    {
        Ok(result) => Response::result(id, result),
        Err(error) => Response::error(Some(id), error),
    };
    let routing = Routing {
        daemon: Some(daemon.clone()),
        client: None,
        ..envelope.routing
    };
    if let Some(answer) = rpc::envelope(routing, &Message::Response(response))
        && server.router.to_daemon(&answer).await.is_err()
    {
        tracing::debug!(%daemon, "the daemon left before its rule match was answered");
    }
}

/// Takes the `approval/report` in `envelope` from `daemon` of `tenant`.
pub(super) async fn report(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    envelope: &Envelope,
) {
    let report: ApprovalReport = match envelope.frame() {
        Ok(Message::Notification(notification))
            if notification.method == ApprovalReportNotice::NAME =>
        {
            match rpc::params(notification.params) {
                Ok(report) => report,
                Err(error) => {
                    tracing::warn!(message = %error.message, "dropped an approval report that does not decode");
                    return;
                }
            }
        }
        _ => {
            tracing::warn!(
                "dropped an approval report that is not an `approval/report` notification"
            );
            return;
        }
    };
    let Some(task) = task_of(server, daemon, tenant, report.task.as_str()).await else {
        tracing::warn!(task = %report.task, "dropped an approval report for a task this daemon does not hold");
        return;
    };
    let user = match (storage::DaemonId::parse(daemon.as_str()), report.client) {
        (Some(id), Some(client)) => server.answers.take(id, client, report.request.clone()),
        _ => None,
    };
    let Some(user) = user else {
        tracing::warn!(%task, item = %report.item.as_str(), "dropped an approval report for an answer this coordinator did not pass on");
        return;
    };
    let action = match report.effect {
        RuleEffect::Allow => AuditAction::ApprovalAllowed,
        RuleEffect::Reject => AuditAction::ApprovalRejected,
    };
    let subject = AuditSubject::Approval {
        thread: report.task.as_str().into(),
        item: report.item.clone(),
    };
    if let Err(error) = server
        .storage
        .append_audit_event(&AuditActor::User(user), action, &subject)
        .await
    {
        tracing::error!(%error, %task, "cannot audit an approval");
    }
    let Some((scope, target)) = RuleScope::of(&report.scope) else {
        return;
    };
    let rule = NewRule {
        tenant: tenant.as_str(),
        task,
        user,
        scope,
        target,
        effect: report.effect,
        now: SystemTime::now(),
    };
    match server.storage.create_rule(&rule).await {
        Ok(rule) => tracing::info!(
            rule = %rule.id.as_str(),
            %task,
            scope = scope.as_str(),
            effect = rule.effect.as_str(),
            "stored an approval rule",
        ),
        Err(error) => tracing::warn!(%error, %task, "cannot store an approval rule"),
    }
}

/// Takes `approval/declined` from `daemon` of `tenant` and writes
/// `approval_rejected` with the daemon as the actor, under ADR 0080. The
/// daemon declined the call without asking, so no user answered it and no
/// rule follows. A notice that does not decode or names a task of another
/// daemon is dropped.
pub(super) async fn declined(
    server: &Server,
    daemon: &DaemonId,
    tenant: &TenantId,
    envelope: &Envelope,
) {
    let declined: ApprovalDeclined = match envelope.frame() {
        Ok(Message::Notification(notification))
            if notification.method == ApprovalDeclinedNotice::NAME =>
        {
            match rpc::params(notification.params) {
                Ok(declined) => declined,
                Err(error) => {
                    tracing::warn!(message = %error.message, "dropped a declined approval that does not decode");
                    return;
                }
            }
        }
        _ => {
            tracing::warn!(
                "dropped a declined approval that is not an `approval/declined` notification"
            );
            return;
        }
    };
    let Some(task) = task_of(server, daemon, tenant, declined.task.as_str()).await else {
        tracing::warn!(task = %declined.task, "dropped a declined approval for a task this daemon does not hold");
        return;
    };
    let Some(actor) = storage::DaemonId::parse(daemon.as_str()) else {
        return;
    };
    let subject = AuditSubject::Approval {
        thread: declined.task.as_str().into(),
        item: declined.item,
    };
    if let Err(error) = server
        .storage
        .append_audit_event(
            &AuditActor::Daemon(actor),
            AuditAction::ApprovalRejected,
            &subject,
        )
        .await
    {
        tracing::error!(%error, %task, "cannot audit an approval the daemon declined");
    }
}

fn internal(error: &dyn std::fmt::Display) -> ErrorObject {
    tracing::error!(%error, "an approval rule request failed");
    ErrorObject::new(
        error_code::INTERNAL_ERROR,
        "the coordinator could not complete the request",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_taken_once_by_its_daemon_client_and_request() {
        let answers = Answers::default();
        let (daemon, other) = (storage::DaemonId::generate(), storage::DaemonId::generate());
        let (first, second) = (UserId::generate(), UserId::generate());
        let client = ClientId::from("c-1");
        let request = Id::from("da-1");
        let now = Instant::now();
        answers.answered(daemon, client.clone(), request.clone(), first, now);
        answers.answered(daemon, client.clone(), request.clone(), second, now);
        assert_eq!(answers.take(other, client.clone(), request.clone()), None);
        assert_eq!(
            answers.take(daemon, ClientId::from("c-2"), request.clone()),
            None
        );
        assert_eq!(
            answers.take(daemon, client.clone(), request.clone()),
            Some(first)
        );
        assert_eq!(answers.take(daemon, client, request), None);
    }

    #[test]
    fn an_answer_expires_after_its_lifetime() {
        let answers = Answers::default();
        let daemon = storage::DaemonId::generate();
        let start = Instant::now();
        answers.answered(
            daemon,
            "c-1".into(),
            Id::from("da-1"),
            UserId::generate(),
            start,
        );
        // The next answer prunes the old one.
        answers.answered(
            daemon,
            "c-1".into(),
            Id::from("da-2"),
            UserId::generate(),
            start + ANSWER_LIFETIME,
        );
        assert_eq!(answers.take(daemon, "c-1".into(), Id::from("da-1")), None);
        assert!(
            answers
                .take(daemon, "c-1".into(), Id::from("da-2"))
                .is_some()
        );
    }
}
