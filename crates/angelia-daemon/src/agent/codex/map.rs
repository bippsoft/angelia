//! How the Codex adapter maps Codex items, approvals and questions onto
//! Angelia items, and answers back onto Codex decisions.

use std::collections::BTreeMap;

use angelia_codex_protocol as codex;
use angelia_protocol::approval::{ApprovalOption, ApprovalOptionKind, ApprovalPrompt, RuleCall};
use angelia_protocol::ask::{Choice, Question};
use angelia_protocol::harness::{HarnessModel, ThinkingLevel};
use angelia_protocol::session::{
    Approval, AskForm, Diff, FileChange, FileChangeKind, Item, ItemContent, ItemStatus, ToolCall,
    ToolKind,
};
use serde_json::{Value, json};

use crate::approval;

/// The workspace path and its canonical form, since Codex reports paths
/// with symbolic links resolved.
pub(super) fn roots(root: &str) -> Vec<String> {
    let mut roots = vec![root.trim_end_matches('/').to_owned()];
    if let Some(canonical) = std::fs::canonicalize(root)
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        && !roots.contains(&canonical)
    {
        roots.push(canonical);
    }
    roots
}

/// `path` relative to the workspace, or unchanged outside it.
pub(super) fn relative(path: &str, roots: &[String]) -> String {
    roots
        .iter()
        .find_map(|root| path.strip_prefix(root.as_str())?.strip_prefix('/'))
        .unwrap_or(path)
        .to_owned()
}

/// The option the decision recorded in `item` names, when it has one.
fn chosen(item: &Item) -> Option<&str> {
    match &item.content {
        ItemContent::Approval(Approval {
            decision: Some(decision),
            ..
        }) => Some(decision.option.as_str()),
        _ => None,
    }
}

/// The Codex decision for the answered approval `item` of the request
/// `params`. An approval without a valid answer declines, and an accepted
/// amendment is the prefix Codex proposed.
pub(super) fn command_decision(
    item: &Item,
    params: &codex::CommandExecutionRequestApprovalParams,
) -> codex::CommandExecutionApprovalDecision {
    use codex::CommandExecutionApprovalDecision as D;
    match chosen(item) {
        Some("accept") => D::Accept,
        Some("acceptForSession") => D::AcceptForSession,
        Some("acceptWithExecpolicyAmendment") => match &params.proposed_execpolicy_amendment {
            Some(prefix) if !prefix.is_empty() => D::AcceptWithExecpolicyAmendment {
                execpolicy_amendment: prefix.clone(),
            },
            _ => D::Decline,
        },
        Some("cancel") => D::Cancel,
        _ => D::Decline,
    }
}

pub(super) fn file_change_decision(item: &Item) -> codex::FileChangeApprovalDecision {
    use codex::FileChangeApprovalDecision as D;
    match chosen(item) {
        Some("accept") => D::Accept,
        Some("acceptForSession") => D::AcceptForSession,
        Some("cancel") => D::Cancel,
        _ => D::Decline,
    }
}

/// What a command that waits for approval acts on, which approval rules
/// match against. The command line alone names it.
pub(super) fn command_call(params: &codex::CommandExecutionRequestApprovalParams) -> RuleCall {
    RuleCall {
        tool: COMMAND.to_owned(),
        input: json!({"command": params.command}),
        paths: Vec::new(),
    }
}

/// What a file change that waits for approval acts on, which is the files
/// of its diff item.
pub(super) fn file_change_call(call: Option<&Item>) -> RuleCall {
    let paths = match call.map(|item| &item.content) {
        Some(ItemContent::Diff(diff)) => diff
            .changes
            .iter()
            .map(|change| change.path.clone())
            .collect(),
        _ => Vec::new(),
    };
    RuleCall {
        tool: FILE_CHANGE.to_owned(),
        input: json!({}),
        paths,
    }
}

const COMMAND: &str = "commandExecution";
const FILE_CHANGE: &str = "fileChange";

fn option(id: &str, label: impl Into<String>, kind: ApprovalOptionKind) -> ApprovalOption {
    ApprovalOption {
        id: id.to_owned(),
        label: label.into(),
        kind,
    }
}

pub(super) fn command_prompt(
    params: &codex::CommandExecutionRequestApprovalParams,
    call: Option<&Item>,
    rule: &RuleCall,
) -> ApprovalPrompt {
    let mut options = vec![
        option("accept", "Yes", ApprovalOptionKind::AllowOnce),
        option(
            "acceptForSession",
            "Yes, and do not ask again for this command in the session",
            ApprovalOptionKind::AllowAlways,
        ),
    ];
    if let Some(prefix) = params
        .proposed_execpolicy_amendment
        .as_ref()
        .filter(|prefix| !prefix.is_empty())
    {
        options.push(option(
            "acceptWithExecpolicyAmendment",
            format!(
                "Yes, and allow commands that start with `{}`",
                prefix.join(" ")
            ),
            ApprovalOptionKind::AllowAlways,
        ));
    }
    options.push(option("decline", "No", ApprovalOptionKind::RejectOnce));
    options.push(option(
        "cancel",
        "No, and stop the turn",
        ApprovalOptionKind::RejectOnce,
    ));
    let title = params
        .command
        .clone()
        .or_else(|| call.and_then(title))
        .unwrap_or_else(|| "a command".to_owned());
    ApprovalPrompt {
        call: call.map_or_else(|| params.item_id.as_str().into(), |item| item.id.clone()),
        tool: COMMAND.to_owned(),
        title,
        reason: params.reason.clone(),
        options,
        scopes: approval::scopes(rule),
    }
}

pub(super) fn file_change_prompt(
    params: &codex::FileChangeRequestApprovalParams,
    call: Option<&Item>,
    rule: &RuleCall,
) -> ApprovalPrompt {
    let options = vec![
        option("accept", "Yes", ApprovalOptionKind::AllowOnce),
        option(
            "acceptForSession",
            "Yes, and do not ask again for these files in the session",
            ApprovalOptionKind::AllowAlways,
        ),
        option("decline", "No", ApprovalOptionKind::RejectOnce),
        option(
            "cancel",
            "No, and stop the turn",
            ApprovalOptionKind::RejectOnce,
        ),
    ];
    ApprovalPrompt {
        call: call.map_or_else(|| params.item_id.as_str().into(), |item| item.id.clone()),
        tool: FILE_CHANGE.to_owned(),
        title: call
            .and_then(title)
            .unwrap_or_else(|| "file changes".to_owned()),
        reason: params.reason.clone(),
        options,
        scopes: approval::scopes(rule),
    }
}

/// The one-line summary of a call item.
fn title(item: &Item) -> Option<String> {
    match &item.content {
        ItemContent::ToolCall(call) => Some(call.title.clone()),
        ItemContent::Diff(diff) if !diff.changes.is_empty() => Some(
            diff.changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        _ => None,
    }
}

/// The questions of a request for user input. Each choice is named by its
/// label, which is how Codex reads an answer.
pub(super) fn questions(params: &codex::ToolRequestUserInputParams) -> Vec<Question> {
    params
        .questions
        .iter()
        .map(|question| {
            let choices: Vec<Choice> = question
                .options
                .iter()
                .flatten()
                .map(|option| Choice {
                    id: option.label.clone(),
                    label: option.label.clone(),
                    description: Some(option.description.clone()).filter(|text| !text.is_empty()),
                })
                .collect();
            Question {
                id: question.id.clone(),
                header: Some(question.header.clone()).filter(|text| !text.is_empty()),
                text: question.question.clone(),
                free_text: question.is_other.unwrap_or(false) || choices.is_empty(),
                choices,
                multiple: false,
                recommended: Vec::new(),
            }
        })
        .collect()
}

/// The answers recorded in the ask form `item`, as Codex reads them.
pub(super) fn input_answers(
    params: &codex::ToolRequestUserInputParams,
    item: &Item,
) -> BTreeMap<String, codex::ToolRequestUserInputAnswer> {
    let ItemContent::AskForm(AskForm {
        answers: Some(answers),
        ..
    }) = &item.content
    else {
        return BTreeMap::new();
    };
    answers
        .iter()
        .filter(|answer| params.questions.iter().any(|q| q.id == answer.question))
        .map(|answer| {
            let mut given = answer.choices.clone();
            given.extend(answer.text.clone().filter(|text| !text.is_empty()));
            (
                answer.question.clone(),
                codex::ToolRequestUserInputAnswer { answers: given },
            )
        })
        .collect()
}

/// The id of a Codex item.
pub(super) fn item_id(item: &codex::ThreadItemVariant) -> String {
    use codex::ThreadItemVariant as V;
    match item {
        V::UserMessage { id, .. }
        | V::AgentMessage { id, .. }
        | V::Reasoning { id, .. }
        | V::CommandExecution { id, .. }
        | V::FileChange { id, .. }
        | V::McpToolCall { id, .. }
        | V::DynamicToolCall { id, .. }
        | V::WebSearch { id, .. } => id.clone(),
        _ => String::new(),
    }
}

/// The status and content of the Angelia item for a Codex item, or `None`
/// for a kind the adapter does not show. `completed` says whether the item
/// came with `item/completed`.
pub(super) fn content(
    item: &codex::ThreadItemVariant,
    completed: bool,
    roots: &[String],
) -> Option<(ItemStatus, ItemContent)> {
    use codex::ThreadItemVariant as V;
    let streamed = if completed {
        ItemStatus::Completed
    } else {
        ItemStatus::InProgress
    };
    Some(match item {
        V::UserMessage { content, .. } => {
            let text = content
                .iter()
                .filter_map(|input| match input {
                    codex::UserInput::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            (ItemStatus::Completed, ItemContent::UserMessage { text })
        }
        V::AgentMessage { text, .. } => {
            (streamed, ItemContent::AgentMessage { text: text.clone() })
        }
        V::Reasoning {
            summary, content, ..
        } => {
            let parts = summary
                .as_ref()
                .filter(|summary| !summary.is_empty())
                .or(content.as_ref());
            let text = parts.map(|parts| parts.join("\n\n")).unwrap_or_default();
            (streamed, ItemContent::Thinking { text })
        }
        V::CommandExecution {
            command,
            command_actions,
            cwd,
            aggregated_output,
            exit_code,
            status,
            ..
        } => {
            let status = match status {
                codex::CommandExecutionStatus::InProgress => ItemStatus::InProgress,
                codex::CommandExecutionStatus::Completed => ItemStatus::Completed,
                codex::CommandExecutionStatus::Failed | codex::CommandExecutionStatus::Declined => {
                    ItemStatus::Failed
                }
            };
            let call = ToolCall {
                name: "commandExecution".to_owned(),
                kind: command_kind(command_actions),
                title: command.clone(),
                input: json!({"command": command, "cwd": cwd}),
                output: aggregated_output.clone(),
                exit_code: exit_code.map(i64::from),
            };
            (status, ItemContent::ToolCall(call))
        }
        V::FileChange {
            changes: patch,
            status,
            ..
        } => {
            let status = match status {
                codex::PatchApplyStatus::InProgress => ItemStatus::InProgress,
                codex::PatchApplyStatus::Completed => ItemStatus::Completed,
                codex::PatchApplyStatus::Failed | codex::PatchApplyStatus::Declined => {
                    ItemStatus::Failed
                }
            };
            let diff = Diff {
                changes: changes(patch, roots),
                output: None,
            };
            (status, ItemContent::Diff(diff))
        }
        V::McpToolCall {
            server,
            tool,
            arguments,
            result,
            error,
            status,
            ..
        } => {
            let status = match status {
                codex::McpToolCallStatus::InProgress => ItemStatus::InProgress,
                codex::McpToolCallStatus::Completed => ItemStatus::Completed,
                codex::McpToolCallStatus::Failed => ItemStatus::Failed,
            };
            let output = error
                .as_ref()
                .map(|error| error.message.clone())
                .or_else(|| {
                    result.as_ref().map(|result| {
                        result
                            .content
                            .iter()
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                });
            let name = format!("{server}.{tool}");
            let call = ToolCall {
                title: name.clone(),
                name,
                kind: ToolKind::Other,
                input: arguments.clone(),
                output,
                exit_code: None,
            };
            (status, ItemContent::ToolCall(call))
        }
        V::DynamicToolCall {
            tool,
            arguments,
            status,
            ..
        } => {
            let status = match status {
                codex::DynamicToolCallStatus::InProgress => ItemStatus::InProgress,
                codex::DynamicToolCallStatus::Completed => ItemStatus::Completed,
                codex::DynamicToolCallStatus::Failed => ItemStatus::Failed,
            };
            let call = ToolCall {
                name: tool.clone(),
                kind: ToolKind::Other,
                title: tool.clone(),
                input: arguments.clone(),
                output: None,
                exit_code: None,
            };
            (status, ItemContent::ToolCall(call))
        }
        V::WebSearch { query, .. } => {
            let call = ToolCall {
                name: "webSearch".to_owned(),
                kind: ToolKind::Fetch,
                title: query.clone(),
                input: json!({"query": query}),
                output: None,
                exit_code: None,
            };
            (streamed, ItemContent::ToolCall(call))
        }
        _ => return None,
    })
}

/// What a command does, from the actions Codex parsed out of it.
fn command_kind(actions: &[codex::CommandAction]) -> ToolKind {
    use codex::CommandAction as A;
    if actions.is_empty() {
        return ToolKind::Execute;
    }
    if actions
        .iter()
        .all(|action| matches!(action, A::Read { .. }))
    {
        ToolKind::Read
    } else if actions.iter().all(|action| {
        matches!(
            action,
            A::Read { .. } | A::ListFiles { .. } | A::Search { .. }
        )
    }) {
        ToolKind::Search
    } else {
        ToolKind::Execute
    }
}

/// The file changes of a Codex patch, with paths relative to the workspace.
pub(super) fn changes(patch: &[codex::FileUpdateChange], roots: &[String]) -> Vec<FileChange> {
    patch
        .iter()
        .map(|change| {
            let (kind, new_path) = match &change.kind {
                codex::PatchChangeKind::Add => (FileChangeKind::Add, None),
                codex::PatchChangeKind::Delete => (FileChangeKind::Delete, None),
                codex::PatchChangeKind::Update { move_path } => (
                    FileChangeKind::Update,
                    move_path.as_deref().map(|path| relative(path, roots)),
                ),
            };
            FileChange {
                path: relative(&change.path, roots),
                change: kind,
                new_path,
                diff: change.diff.clone(),
            }
        })
        .collect()
}

/// The model `model/list` reported, as `harness/list` reports it. The id is
/// the model's `model`, which `turn/start` takes and `thread/start`
/// reports, so the composer can match it against the thread's model. Each
/// reasoning effort is both the id and the name of its level, under
/// ADR 0060.
pub(super) fn harness_model(model: codex::Model) -> HarnessModel {
    HarnessModel {
        id: model.model,
        name: model.display_name,
        description: Some(model.description).filter(|text| !text.is_empty()),
        default: model.is_default,
        hidden: model.hidden,
        levels: model
            .supported_reasoning_efforts
            .into_iter()
            .map(|option| ThinkingLevel {
                id: option.reasoning_effort.clone(),
                name: option.reasoning_effort,
                description: Some(option.description).filter(|text| !text.is_empty()),
            })
            .collect(),
        default_level: Some(model.default_reasoning_effort),
    }
}
