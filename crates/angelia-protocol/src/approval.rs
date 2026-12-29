//! Tool approvals, which the daemon requests from the client under ADR 0019.
//!
//! When an agent asks permission to run a tool, the daemon first sends
//! `rule/match` with a [`RuleCall`] to the coordinator, which holds the
//! approval rules. A matching rule answers at once, and the thread records
//! an [`Approval`](crate::session::Approval) item whose decision names the
//! rule. Otherwise the daemon sends an `approval/request` with
//! [`ApprovalParams`], waits for the [`ApprovalResponse`], and reports the
//! answer to the coordinator with an [`ApprovalReport`]. A scope other than
//! `once` in that answer becomes an [`ApprovalRule`], which clients list
//! with `rule/list` and remove with `rule/revoke`.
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
use crate::task::TaskId;
use crate::{ClientId, DaemonId, Id};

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
    /// The scope chosen, or for an answer by a rule the scope of the rule.
    pub scope: ApprovalScope,
    /// The rule that answered without asking, absent when a user answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleId>,
}

/// Whether a rule allows or rejects the calls it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    /// The rule answers with the first option of kind `allow_once`.
    Allow,
    /// The rule answers with the first option of kind `reject_once`.
    Reject,
}

impl RuleEffect {
    /// The effect of answering with an option of `kind`.
    pub fn of(kind: ApprovalOptionKind) -> Self {
        match kind {
            ApprovalOptionKind::AllowOnce | ApprovalOptionKind::AllowAlways => Self::Allow,
            ApprovalOptionKind::RejectOnce | ApprovalOptionKind::RejectAlways => Self::Reject,
        }
    }

    /// The name on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Reject => "reject",
        }
    }

    /// The first option in `options` a rule of this effect answers with.
    pub fn option<'a>(&self, options: &'a [ApprovalOption]) -> Option<&'a ApprovalOption> {
        let kind = match self {
            Self::Allow => ApprovalOptionKind::AllowOnce,
            Self::Reject => ApprovalOptionKind::RejectOnce,
        };
        options.iter().find(|option| option.kind == kind)
    }
}

/// What a call acts on, which the daemon builds for each approval and a
/// rule's target is compared with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuleCall {
    /// The tool name as the vendor reports it.
    pub tool: String,
    /// The tool arguments that name the call, such as the command line.
    pub input: Value,
    /// The files the call acts on, relative to the workspace root, or none
    /// when the call names no file inside the workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

impl RuleCall {
    /// The targets a rule made from this call can have. A call on one file
    /// offers the file and its directory, a call on several files offers
    /// the directory that holds them all, and a call on no file offers the
    /// same call again. Each target matches this call.
    pub fn targets(&self) -> Vec<RuleTarget> {
        let tool = self.tool.clone();
        if self.paths.is_empty() || !self.paths.iter().all(|path| is_relative_path(path)) {
            return vec![RuleTarget::Call {
                tool,
                input: self.input.clone(),
            }];
        }
        let first = &self.paths[0];
        let directory = self
            .paths
            .iter()
            .fold(parent(first).to_owned(), |common, path| {
                common_directory(&common, parent(path))
            });
        let mut targets = Vec::new();
        if self.paths.iter().all(|path| path == first) {
            targets.push(RuleTarget::File {
                tool: tool.clone(),
                path: first.clone(),
            });
        }
        targets.push(RuleTarget::Directory {
            tool,
            path: directory,
        });
        targets
    }
}

/// The directory that holds `path`, or `.` for the workspace root.
fn parent(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or(".", |(directory, _)| directory)
}

/// The deepest directory that holds both `one` and `two`.
fn common_directory(one: &str, two: &str) -> String {
    let shared: Vec<&str> = one
        .split('/')
        .zip(two.split('/'))
        .take_while(|(left, right)| left == right && *left != ".")
        .map(|(left, _)| left)
        .collect();
    if shared.is_empty() {
        ".".to_owned()
    } else {
        shared.join("/")
    }
}

/// Whether `path` is a path inside the workspace with no empty, `.` or `..`
/// component.
pub fn is_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."))
}

impl RuleTarget {
    /// The tool the target names.
    pub fn tool(&self) -> &str {
        match self {
            Self::Call { tool, .. } | Self::File { tool, .. } | Self::Directory { tool, .. } => {
                tool
            }
        }
    }

    /// Whether a rule may store this target. A file needs a path inside the
    /// workspace, and a directory needs one or `.` for the whole workspace.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Call { tool, .. } => !tool.is_empty(),
            Self::File { tool, path } => !tool.is_empty() && is_relative_path(path),
            Self::Directory { tool, path } => {
                !tool.is_empty() && (path == "." || is_relative_path(path))
            }
        }
    }

    /// Whether a rule with this target answers `call`. A file matches a
    /// call on that file alone, a directory a call whose every file lies
    /// under it, and a call the same tool with the same input.
    pub fn matches(&self, call: &RuleCall) -> bool {
        if self.tool() != call.tool {
            return false;
        }
        let inside = |test: &dyn Fn(&str) -> bool| {
            !call.paths.is_empty()
                && call
                    .paths
                    .iter()
                    .all(|path| is_relative_path(path) && test(path))
        };
        match self {
            Self::Call { input, .. } => *input == call.input,
            Self::File { path: file, .. } => inside(&|path| path == file),
            Self::Directory {
                path: directory, ..
            } => inside(&|path| {
                directory == "."
                    || path
                        .strip_prefix(directory.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            }),
        }
    }
}

/// An approval rule as the coordinator stores it under ADR 0019.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalRule {
    pub id: RuleId,
    /// The scope the user chose, which is `task` or `repository` and holds
    /// the target.
    pub scope: ApprovalScope,
    pub effect: RuleEffect,
    /// The task whose approval made the rule. A `task` rule answers in this
    /// task alone.
    pub task: TaskId,
    /// The daemon of that task.
    pub daemon: DaemonId,
    /// The repository of that task. A `repository` rule answers in every
    /// task of this repository that its user created.
    pub repository: String,
    /// The coordinator's id for the user the rule answers for.
    pub user: String,
    /// When the coordinator stored the rule, in milliseconds since the Unix
    /// epoch.
    pub created_at: u64,
}

/// The params of `rule/match`, which the daemon sends before it asks the
/// user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuleMatchParams {
    /// The task the agent works on, whose id is also the thread id.
    pub task: TaskId,
    /// The approval item that records the prompt.
    pub item: ItemId,
    /// What the call acts on.
    pub call: RuleCall,
}

/// The result of `rule/match`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuleMatchResult {
    /// The rule that answers the call, absent when the user is to be asked.
    /// The coordinator has written the answer to the audit log before it
    /// sends a rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<ApprovalRule>,
}

/// The params of `approval/report`, which the daemon sends for each answer
/// a user gave to one of its approval requests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalReport {
    /// The task, whose id is also the thread id.
    pub task: TaskId,
    /// The approval item that records the answer.
    pub item: ItemId,
    /// The id of the `approval/request` the user answered.
    pub request: Id,
    /// The client connection the answer came from, as the coordinator named
    /// it in `routing.client`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientId>,
    /// Whether the chosen option allows or rejects.
    pub effect: RuleEffect,
    /// The scope the user chose. A scope other than `once` asks the
    /// coordinator to store a rule.
    pub scope: ApprovalScope,
}

/// The params of `rule/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleListParams {}

/// The result of `rule/list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuleListResult {
    /// Every rule of the tenant, oldest first.
    pub rules: Vec<ApprovalRule>,
}

/// The params of `rule/revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleRevokeParams {
    /// The rule to remove. A rule the tenant does not hold is
    /// [`RULE_UNKNOWN`](crate::error_code::RULE_UNKNOWN).
    pub rule: RuleId,
}

/// The params of `approval/declined`, which a daemon sends to the
/// coordinator for each approval it declined itself without asking, such
/// as a file change in Plan only under ADR 0060. The coordinator audits each
/// one with the daemon as the actor. A user's answer travels as
/// `approval/report` instead, under ADR 0081.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalDeclined {
    /// The task, whose id is also the thread id.
    pub task: TaskId,
    /// The approval item that records the decline.
    pub item: ItemId,
    /// Why the daemon declined without asking.
    pub reason: DeclineReason,
}

/// Why a daemon declined an approval without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeclineReason {
    /// The turn runs in Plan only, which permits no file change.
    PlanOnly,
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

    fn call(tool: &str, input: Value, paths: &[&str]) -> RuleCall {
        RuleCall {
            tool: tool.into(),
            input,
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        }
    }

    #[test]
    fn a_call_offers_targets_that_match_it() {
        let file = |path: &str| RuleTarget::File {
            tool: "Edit".into(),
            path: path.into(),
        };
        let directory = |path: &str| RuleTarget::Directory {
            tool: "Edit".into(),
            path: path.into(),
        };
        let cases = [
            (
                call("Edit", json!({}), &["src/a/lib.rs"]),
                vec![file("src/a/lib.rs"), directory("src/a")],
            ),
            (
                call("Edit", json!({}), &["README.md"]),
                vec![file("README.md"), directory(".")],
            ),
            (
                call("Edit", json!({}), &["src/a/x.rs", "src/b.rs"]),
                vec![directory("src")],
            ),
            (
                call("Edit", json!({}), &["src/x.rs", "docs/y.md"]),
                vec![directory(".")],
            ),
            (
                call(
                    "Edit",
                    json!({"file_path": "/etc/passwd"}),
                    &["../etc/passwd"],
                ),
                vec![RuleTarget::Call {
                    tool: "Edit".into(),
                    input: json!({"file_path": "/etc/passwd"}),
                }],
            ),
            (
                call("Bash", json!({"command": "ls"}), &[]),
                vec![RuleTarget::Call {
                    tool: "Bash".into(),
                    input: json!({"command": "ls"}),
                }],
            ),
        ];
        for (call, targets) in cases {
            assert_eq!(call.targets(), targets, "{call:?}");
            for target in &targets {
                assert!(target.is_valid(), "{target:?}");
                assert!(target.matches(&call), "{target:?} {call:?}");
            }
        }
    }

    #[test]
    fn a_target_matches_its_tool_and_paths_alone() {
        let directory = RuleTarget::Directory {
            tool: "Edit".into(),
            path: "src".into(),
        };
        assert!(directory.matches(&call("Edit", json!({}), &["src/a.rs", "src/b/c.rs"])));
        for other in [
            call("Write", json!({}), &["src/a.rs"]),
            call("Edit", json!({}), &["src2/a.rs"]),
            call("Edit", json!({}), &["src"]),
            call("Edit", json!({}), &["src/a.rs", "lib.rs"]),
            call("Edit", json!({}), &["src/../lib.rs"]),
            call("Edit", json!({}), &[]),
        ] {
            assert!(!directory.matches(&other), "{other:?}");
        }
        let file = RuleTarget::File {
            tool: "Edit".into(),
            path: "src/a.rs".into(),
        };
        assert!(file.matches(&call("Edit", json!({"x": 1}), &["src/a.rs"])));
        assert!(!file.matches(&call("Edit", json!({}), &["src/a.rs", "src/b.rs"])));
        let command = RuleTarget::Call {
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
        };
        assert!(command.matches(&call("Bash", json!({"command": "ls"}), &[])));
        assert!(!command.matches(&call("Bash", json!({"command": "ls -a"}), &[])));
        for invalid in [
            RuleTarget::File {
                tool: "Edit".into(),
                path: ".".into(),
            },
            RuleTarget::Directory {
                tool: "Edit".into(),
                path: "/etc".into(),
            },
            RuleTarget::Directory {
                tool: String::new(),
                path: "src".into(),
            },
        ] {
            assert!(!invalid.is_valid(), "{invalid:?}");
        }
    }

    #[test]
    fn an_effect_answers_with_the_first_option_of_its_kind() {
        let options = [
            ApprovalOption {
                id: "accept".into(),
                label: "Yes".into(),
                kind: ApprovalOptionKind::AllowOnce,
            },
            ApprovalOption {
                id: "decline".into(),
                label: "No".into(),
                kind: ApprovalOptionKind::RejectOnce,
            },
            ApprovalOption {
                id: "cancel".into(),
                label: "No, and stop".into(),
                kind: ApprovalOptionKind::RejectOnce,
            },
        ];
        assert_eq!(RuleEffect::Allow.option(&options).unwrap().id, "accept");
        assert_eq!(RuleEffect::Reject.option(&options).unwrap().id, "decline");
        assert_eq!(RuleEffect::Allow.option(&options[1..]), None);
        assert_eq!(
            RuleEffect::of(ApprovalOptionKind::AllowAlways),
            RuleEffect::Allow
        );
        assert_eq!(
            RuleEffect::of(ApprovalOptionKind::RejectAlways),
            RuleEffect::Reject
        );
        assert_eq!(serde_json::to_value(RuleEffect::Reject).unwrap(), "reject");
    }
}
