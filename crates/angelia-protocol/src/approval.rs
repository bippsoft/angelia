//! Tool approvals, which the daemon requests from the client under ADR 0019.
//!
//! When an agent asks permission to run a tool, the daemon first checks the
//! approval rules of its tenant. A matching rule answers at once, and the
//! thread records an [`Approval`](crate::session::Approval) item whose
//! decision names the rule. Otherwise the daemon sends an `approval/request`
//! with [`ApprovalParams`] and waits for the [`ApprovalResponse`].
//!
//! A request offers two independent choices. The options are the ones the
//! vendor offered, passed through with their ids. The scopes are Angelia's
//! own, and say whether the answer becomes a rule and how far it reaches.
//! The daemon lists every scope it accepts, and the response echoes one of
//! them unchanged, so the daemon rejects a response whose option or scope it
//! did not offer by comparing values.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::string_id;
use crate::session::{ItemId, TurnId};

string_id! {
    /// An approval rule stored in the coordinator.
    RuleId
}

/// The params of `approval/request`, sent from the daemon to the client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalParams {
    /// The turn the agent is in.
    pub turn: TurnId,
    /// The approval item that records this request in the thread.
    pub item: ItemId,
    /// What the agent asks to do and the answers on offer.
    pub prompt: ApprovalPrompt,
}

/// What an agent asks to do and the answers on offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalPrompt {
    /// The tool call or diff item waiting for this approval.
    pub call: ItemId,
    /// The tool name as the vendor reports it.
    pub tool: String,
    /// The one-line summary the dock shows, such as the command line.
    pub title: String,
    /// The agent's stated reason, when the vendor reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The options the vendor offered, in the vendor's order.
    pub options: Vec<ApprovalOption>,
    /// The scopes the daemon accepts for an answer. `once` is always
    /// offered.
    pub scopes: Vec<ApprovalScope>,
}

/// One answer a vendor offers to an approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalOption {
    /// The id the response names. The adapter chooses it and maps it back
    /// to the vendor's answer.
    pub id: String,
    /// The label the dock shows.
    pub label: String,
    /// Whether the option allows or rejects, and for how long the vendor
    /// remembers it.
    pub kind: ApprovalOptionKind,
}

/// The effect of an [`ApprovalOption`]. The values are the permission option
/// kinds of ACP, per ADR 0008.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOptionKind {
    /// Allow this call.
    AllowOnce,
    /// Allow this call, and let the vendor allow similar calls without
    /// asking.
    AllowAlways,
    /// Reject this call.
    RejectOnce,
    /// Reject this call, and let the vendor reject similar calls without
    /// asking.
    RejectAlways,
}

/// How far an answer reaches, tagged by `type`.
///
/// ADR 0019 sets the default scope of a rule to the current task, and
/// remembering a decision widens it to the repository for that user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalScope {
    /// Answer this call only, without a rule.
    Once,
    /// Store a rule that answers matching calls for the rest of the task.
    Task {
        /// Which later calls the rule answers.
        target: RuleTarget,
    },
    /// Store a rule that answers matching calls in this repository for this
    /// user.
    Repository {
        /// Which later calls the rule answers.
        target: RuleTarget,
    },
}

/// Which calls an approval rule answers, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuleTarget {
    /// The same tool called with the same input.
    Call {
        /// The tool name.
        tool: String,
        /// The tool arguments.
        input: Value,
    },
    /// The tool acting on one file.
    File {
        /// The tool name.
        tool: String,
        /// The path relative to the workspace root.
        path: String,
    },
    /// The tool acting on anything under one directory.
    Directory {
        /// The tool name.
        tool: String,
        /// The path relative to the workspace root.
        path: String,
    },
}

/// The result of `approval/request`, sent from the client to the daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalResponse {
    /// The [`ApprovalOption::id`] the user chose.
    pub option: String,
    /// One of the scopes the request offered, unchanged.
    pub scope: ApprovalScope,
}

/// The answer an approval item records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalDecision {
    /// The [`ApprovalOption::id`] chosen.
    pub option: String,
    /// The scope chosen.
    pub scope: ApprovalScope,
    /// The rule that answered without asking, absent when a user answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleId>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn scopes() -> Vec<ApprovalScope> {
        let file = RuleTarget::File {
            tool: "Edit".into(),
            path: "src/lib.rs".into(),
        };
        let directory = RuleTarget::Directory {
            tool: "Edit".into(),
            path: "src".into(),
        };
        vec![
            ApprovalScope::Once,
            ApprovalScope::Task {
                target: file.clone(),
            },
            ApprovalScope::Task {
                target: directory.clone(),
            },
            ApprovalScope::Repository { target: file },
            ApprovalScope::Repository { target: directory },
        ]
    }

    #[test]
    fn request_carries_vendor_options_and_rule_scopes() {
        let request = ApprovalParams {
            turn: "tu-1".into(),
            item: "it-2".into(),
            prompt: ApprovalPrompt {
                call: "it-1".into(),
                tool: "Edit".into(),
                title: "src/lib.rs".into(),
                reason: Some("fix the import".into()),
                options: vec![
                    ApprovalOption {
                        id: "accept".into(),
                        label: "Yes".into(),
                        kind: ApprovalOptionKind::AllowOnce,
                    },
                    ApprovalOption {
                        id: "accept_session".into(),
                        label: "Yes, for this session".into(),
                        kind: ApprovalOptionKind::AllowAlways,
                    },
                    ApprovalOption {
                        id: "decline".into(),
                        label: "No".into(),
                        kind: ApprovalOptionKind::RejectOnce,
                    },
                    ApprovalOption {
                        id: "never".into(),
                        label: "Never".into(),
                        kind: ApprovalOptionKind::RejectAlways,
                    },
                ],
                scopes: scopes(),
            },
        };
        let wire = json!({
            "turn": "tu-1",
            "item": "it-2",
            "prompt": {
                "call": "it-1",
                "tool": "Edit",
                "title": "src/lib.rs",
                "reason": "fix the import",
                "options": [
                    {"id": "accept", "label": "Yes", "kind": "allow_once"},
                    {"id": "accept_session", "label": "Yes, for this session", "kind": "allow_always"},
                    {"id": "decline", "label": "No", "kind": "reject_once"},
                    {"id": "never", "label": "Never", "kind": "reject_always"},
                ],
                "scopes": [
                    {"type": "once"},
                    {"type": "task", "target": {"type": "file", "tool": "Edit", "path": "src/lib.rs"}},
                    {"type": "task", "target": {"type": "directory", "tool": "Edit", "path": "src"}},
                    {"type": "repository", "target": {"type": "file", "tool": "Edit", "path": "src/lib.rs"}},
                    {"type": "repository", "target": {"type": "directory", "tool": "Edit", "path": "src"}},
                ],
            },
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<ApprovalParams>(wire).unwrap(),
            request
        );
    }

    #[test]
    fn response_names_an_offered_option_and_scope() {
        for scope in scopes() {
            let response = ApprovalResponse {
                option: "accept".into(),
                scope: scope.clone(),
            };
            let text = serde_json::to_string(&response).unwrap();
            let decoded: ApprovalResponse = serde_json::from_str(&text).unwrap();
            assert_eq!(decoded, response);
            assert!(scopes().contains(&decoded.scope));
        }
        let wire = json!({"option": "accept", "scope": {"type": "once"}});
        assert_eq!(
            serde_json::from_value::<ApprovalResponse>(wire).unwrap(),
            ApprovalResponse {
                option: "accept".into(),
                scope: ApprovalScope::Once,
            }
        );
    }

    #[test]
    fn unknown_members_are_ignored() {
        let wire = json!({
            "option": "accept",
            "scope": {"type": "task", "later": 1, "target": {"type": "file", "tool": "Edit", "path": "a", "later": 2}},
            "later": 3,
        });
        assert!(serde_json::from_value::<ApprovalResponse>(wire).is_ok());
    }

    #[test]
    fn unknown_scopes_and_option_kinds_are_rejected() {
        let cases = [
            json!({"option": "accept", "scope": {"type": "forever"}}),
            json!({"option": "accept", "scope": {"type": "task"}}),
            json!({"option": "accept", "scope": {"type": "task", "target": {"type": "host", "tool": "Bash"}}}),
            json!({"option": "accept"}),
        ];
        for wire in cases {
            assert!(
                serde_json::from_value::<ApprovalResponse>(wire.clone()).is_err(),
                "{wire}"
            );
        }
        assert!(serde_json::from_value::<ApprovalOptionKind>(json!("allow_for_session")).is_err());
    }
}
