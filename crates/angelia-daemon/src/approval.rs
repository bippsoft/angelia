//! The approval rules of ADR 0019 as the daemon applies them, under
//! ADR 0081.
//!
//! An adapter describes each call that waits for approval as a
//! [`RuleCall`] and offers the scopes [`scopes`] lists, which are `once` and
//! a `task` and a `repository` scope for each target of the call. Then
//! [`approve`] sends `rule/match` to the coordinator, which holds the rules.
//! A rule the coordinator returns has been written to the audit log, and
//! the daemon answers with the first option of the rule's effect without
//! asking. Otherwise, or when the coordinator does not answer within
//! [`MATCH_TIMEOUT`], the daemon asks every client with `approval/request`
//! and takes the first answer with a result under ADR 0089. It checks that
//! the answer names an option and a scope it offered, and reports it with
//! `approval/report`, so the coordinator audits it and stores a rule for a
//! scope other than `once`.

use std::time::Duration;

use angelia_protocol::ErrorObject;
use angelia_protocol::approval::{
    ApprovalDecision, ApprovalParams, ApprovalReport, ApprovalScope, RuleCall, RuleEffect,
    RuleMatchParams,
};
use angelia_protocol::method::{ApprovalReportNotice, ApprovalRequest, RuleMatch};

use crate::session::Recorder;

/// How long the daemon waits for the coordinator's `rule/match` before it
/// asks the user.
pub const MATCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The scopes an approval of `call` offers.
pub fn scopes(call: &RuleCall) -> Vec<ApprovalScope> {
    let targets = call.targets();
    let mut scopes = vec![ApprovalScope::Once];
    scopes.extend(targets.iter().map(|target| ApprovalScope::Task {
        target: target.clone(),
    }));
    scopes.extend(
        targets
            .into_iter()
            .map(|target| ApprovalScope::Repository { target }),
    );
    scopes
}

/// Why an approval has no decision.
#[derive(Debug)]
pub enum Refused {
    /// The answer named an option or a scope the request did not offer.
    NotOffered,
    /// No answer came, or the result of the answer does not decode. An
    /// error answer from a client is no answer, so the request waits on.
    Failed(ErrorObject),
}

/// Answers the approval `params` of `call` by a rule, or asks every client
/// and returns the answer it checked.
pub async fn approve(
    recorder: &Recorder,
    params: &ApprovalParams,
    call: &RuleCall,
) -> Result<ApprovalDecision, Refused> {
    if let Some(decision) = by_rule(recorder, params, call).await {
        return Ok(decision);
    }
    let answered = recorder
        .answered::<ApprovalRequest>(params)
        .await
        .map_err(Refused::Failed)?;
    let response = answered.result;
    let prompt = &params.prompt;
    let option = prompt
        .options
        .iter()
        .find(|option| option.id == response.option)
        .filter(|_| prompt.scopes.contains(&response.scope))
        .ok_or(Refused::NotOffered)?;
    recorder.report::<ApprovalReportNotice>(&ApprovalReport {
        task: recorder.task().clone(),
        item: params.item.clone(),
        request: answered.request,
        client: answered.client,
        effect: RuleEffect::of(option.kind),
        scope: response.scope.clone(),
    });
    Ok(ApprovalDecision {
        option: response.option,
        scope: response.scope,
        rule: None,
    })
}

/// The decision of the rule the coordinator returns for `call`, if any.
async fn by_rule(
    recorder: &Recorder,
    params: &ApprovalParams,
    call: &RuleCall,
) -> Option<ApprovalDecision> {
    let task = recorder.task();
    let request = RuleMatchParams {
        task: task.clone(),
        item: params.item.clone(),
        call: call.clone(),
    };
    let rule = match tokio::time::timeout(
        MATCH_TIMEOUT,
        recorder.coordinator::<RuleMatch>(&request),
    )
    .await
    {
        Ok(Ok(found)) => found.rule?,
        Ok(Err(error)) => {
            eprintln!(
                "Asked the user about {} in task {task}, since no rule could be matched: {}.",
                call.tool, error.message
            );
            return None;
        }
        Err(_) => {
            eprintln!(
                "Asked the user about {} in task {task}, since the coordinator did not match a rule in time.",
                call.tool
            );
            return None;
        }
    };
    let Some(option) = rule.effect.option(&params.prompt.options) else {
        eprintln!(
            "Asked the user about {} in task {task}, since rule {} found no option to answer with.",
            call.tool,
            rule.id.as_str()
        );
        return None;
    };
    println!(
        "Rule {} answered {} in task {task} with {}.",
        rule.id.as_str(),
        call.tool,
        option.id
    );
    Some(ApprovalDecision {
        option: option.id.clone(),
        scope: rule.scope,
        rule: Some(rule.id),
    })
}
