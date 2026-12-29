//! The Thread, Turn and Item model of an agent session.
//!
//! A [`Thread`] is one agent conversation. Each prompt the user sends starts a
//! [`Turn`], and everything that happens in the turn is an [`Item`], such as a
//! message, a tool call or an approval. The Claude Code and Codex adapters map
//! their vendor events onto these types, and the chat surface of ADR 0026
//! renders one card per item.
//!
//! The thread a message concerns is named in `routing.thread` of its
//! envelope, so the types here do not repeat it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ThreadId;
use crate::approval::{ApprovalDecision, ApprovalPrompt};
use crate::ask::{Answer, Question};
use crate::envelope::string_id;

string_id! {
    /// A turn within a thread.
    TurnId
}

string_id! {
    /// An item within a thread. Item ids are unique across the turns of
    /// their thread.
    ItemId
}

/// One agent conversation, as a client reads it when it joins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Thread {
    /// The thread id, which is also `routing.thread` of its messages.
    pub id: ThreadId,
    /// The model the next turn runs on, absent until the agent reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The thinking level the next turn runs with, absent until a turn
    /// names one or the agent reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// The mode the next turn runs in, absent until a turn names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// The turns of the thread, oldest first.
    #[serde(default)]
    pub turns: Vec<Turn>,
}

/// One prompt from the user and the work the agent did for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Turn {
    /// The turn id.
    pub id: TurnId,
    /// Where the turn is in its lifecycle.
    pub status: TurnStatus,
    /// The model that ran the turn, absent when the agent did not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The thinking level the turn ran with, absent when neither the turn
    /// nor the agent named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// The mode the turn ran in, absent when no turn of the task named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Token use and cost, absent until the agent reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Why the turn failed, present only when `status` is `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The items of the turn in the order they started. `turn/started` and
    /// `turn/completed` leave this empty, since items arrive through the
    /// item notifications.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
}

/// How much the agent may change, which a turn chooses under ADR 0060.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The agent's default approval mode of ADR 0019, which asks before
    /// each action.
    Build,
    /// Plan only. The agent runs in its harness's read-only mode, and the
    /// daemon denies every file change without asking.
    Plan,
}

/// The lifecycle of a [`Turn`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    /// The agent is working.
    InProgress,
    /// The agent finished the turn.
    Completed,
    /// The user interrupted the turn.
    Interrupted,
    /// The turn ended with an error.
    Failed,
}

/// Token use and cost of a turn, which the status line of ADR 0026 shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    /// Input tokens, including cached ones.
    pub input_tokens: u64,
    /// Input tokens served from the vendor's prompt cache.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Output tokens, including thinking.
    pub output_tokens: u64,
    /// Tokens in the context window after the turn, absent when the agent
    /// does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// The size of the model's context window in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Cost in US dollars, absent when the agent reports none, as on a
    /// subscription.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// One thing that happened in a turn, which the chat surface renders as one
/// card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    /// The item id.
    pub id: ItemId,
    /// Where the item is in its lifecycle.
    pub status: ItemStatus,
    /// What the item is.
    pub content: ItemContent,
}

/// The lifecycle of an [`Item`]. The values are the tool call statuses of
/// ACP, per ADR 0008.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// The item has not started, such as a tool call waiting for approval or
    /// an approval waiting for an answer.
    Pending,
    /// The item is streaming or running.
    InProgress,
    /// The item finished. An approval or ask form is answered.
    Completed,
    /// The item failed or was declined. An approval or ask form was
    /// withdrawn without an answer, such as when the turn was interrupted.
    Failed,
}

/// The kinds of item, tagged by `type`.
///
/// An item kind this build does not know decodes as
/// [`ItemContent::Unsupported`], so a later v1 build can add a kind and older
/// clients render a placeholder card instead of failing the message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemContent {
    /// A prompt the user sent.
    UserMessage {
        /// The prompt as Markdown.
        text: String,
    },
    /// Text the agent wrote to the user.
    AgentMessage {
        /// The message as Markdown.
        text: String,
    },
    /// The agent's reasoning, which the chat surface can hide.
    Thinking {
        /// The reasoning text, or a summary of it when the vendor reports
        /// only a summary. Empty when the vendor redacts it.
        text: String,
    },
    /// A tool the agent called, rendered as a one-line tool card.
    ToolCall(ToolCall),
    /// File changes, rendered as an edit card with inline diffs.
    Diff(Diff),
    /// The agent's plan, rendered as a todo tree.
    TodoList(TodoList),
    /// A tool approval, rendered in the approval dock while it is pending.
    Approval(Approval),
    /// Questions from the agent, rendered as an inline form.
    AskForm(AskForm),
    /// An item kind this build does not know. It is absent from the schema,
    /// and serializing it fails, so a sender cannot write it.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unsupported,
}

/// A tool the agent called.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolCall {
    /// The tool name as the vendor reports it, such as `Bash` or an MCP tool
    /// name.
    pub name: String,
    /// What the tool does, for the card's glyph.
    pub kind: ToolKind,
    /// The one-line target the card shows, such as the command line or the
    /// file path.
    pub title: String,
    /// The tool arguments as the vendor reports them, or `null`.
    pub input: Value,
    /// The output the card shows when expanded, absent until the tool
    /// produces any. Streamed output arrives through `item/delta`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The exit code of a command, absent for other tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// What a tool does. The values are the tool kinds of ACP, per ADR 0008, and
/// a kind this build does not know decodes as [`ToolKind::Other`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Reads files or data.
    Read,
    /// Changes files. Adapters report a change they can read as a
    /// [`Diff`] item instead.
    Edit,
    /// Deletes files.
    Delete,
    /// Moves or renames files.
    Move,
    /// Searches files or data.
    Search,
    /// Runs a command or code.
    Execute,
    /// Reasons or plans without side effects.
    Think,
    /// Fetches from the network.
    Fetch,
    /// Any other tool.
    #[serde(other)]
    Other,
}

/// File changes the agent made or proposes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Diff {
    /// The changed files.
    pub changes: Vec<FileChange>,
    /// What the edit tool reported, such as the reason an edit failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// A change to one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileChange {
    /// The path relative to the workspace root.
    pub path: String,
    /// Whether the file is added, deleted or updated.
    pub change: FileChangeKind,
    /// The new path when the change renames the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_path: Option<String>,
    /// The change as a unified diff.
    pub diff: String,
}

/// How a [`FileChange`] changes its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    /// The file is new.
    Add,
    /// The file is removed.
    Delete,
    /// The file is modified, and possibly renamed.
    Update,
}

/// The agent's plan. Each update replaces the whole list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TodoList {
    /// The entries in the agent's order.
    pub entries: Vec<TodoEntry>,
    /// Why the agent changed the plan, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

/// One entry of a [`TodoList`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TodoEntry {
    /// What the step is.
    pub text: String,
    /// Where the step is.
    pub status: TodoStatus,
    /// The phrasing the agent shows while the step runs, such as
    /// `Running the tests`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_text: Option<String>,
    /// The phase the todo tree groups the step under, absent when the agent
    /// names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// The status of a [`TodoEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Done.
    Completed,
}

/// A tool approval as it appears in the thread.
///
/// The item is `pending` while the daemon waits for an answer, `completed`
/// once a user or a rule answered, and `failed` when the request was
/// withdrawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    /// What the agent asks to do and the answers on offer.
    pub prompt: ApprovalPrompt,
    /// The answer, absent while the approval is pending or after it was
    /// withdrawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ApprovalDecision>,
}

/// Questions from the agent as they appear in the thread.
///
/// The item is `pending` until the user answers, `completed` after, and
/// `failed` when the questions were withdrawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskForm {
    /// The questions in the agent's order.
    pub questions: Vec<Question>,
    /// The user's answers, absent until the user answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<Answer>>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::approval::{
        ApprovalDecision, ApprovalOption, ApprovalOptionKind, ApprovalPrompt, ApprovalScope,
        RuleTarget,
    };
    use crate::ask::{Answer, Choice, Question};

    fn item(status: ItemStatus, content: ItemContent) -> Item {
        Item {
            id: "it-1".into(),
            status,
            content,
        }
    }

    /// Checks the wire form of an item and that it decodes back unchanged.
    fn round_trip(item: &Item, content: Value) {
        let wire = json!({"id": "it-1", "status": item.status, "content": content});
        assert_eq!(serde_json::to_value(item).unwrap(), wire);
        assert_eq!(&serde_json::from_value::<Item>(wire).unwrap(), item);
    }

    fn prompt() -> ApprovalPrompt {
        ApprovalPrompt {
            call: "it-0".into(),
            tool: "Bash".into(),
            title: "cargo test".into(),
            reason: None,
            options: vec![ApprovalOption {
                id: "allow".into(),
                label: "Allow".into(),
                kind: ApprovalOptionKind::AllowOnce,
            }],
            scopes: vec![ApprovalScope::Once],
        }
    }

    #[test]
    fn message_and_thinking_items_round_trip() {
        let cases = [
            (
                ItemContent::UserMessage {
                    text: "fix the build".into(),
                },
                json!({"type": "user_message", "text": "fix the build"}),
            ),
            (
                ItemContent::AgentMessage {
                    text: "Done.".into(),
                },
                json!({"type": "agent_message", "text": "Done."}),
            ),
            (
                ItemContent::Thinking {
                    text: "The import is missing.".into(),
                },
                json!({"type": "thinking", "text": "The import is missing."}),
            ),
        ];
        for (content, wire) in cases {
            round_trip(&item(ItemStatus::Completed, content), wire);
        }
    }

    #[test]
    fn tool_call_item_round_trips() {
        let call = ToolCall {
            name: "Bash".into(),
            kind: ToolKind::Execute,
            title: "cargo test".into(),
            input: json!({"command": "cargo test"}),
            output: Some("test result: ok".into()),
            exit_code: Some(0),
        };
        round_trip(
            &item(ItemStatus::Completed, ItemContent::ToolCall(call.clone())),
            json!({
                "type": "tool_call",
                "name": "Bash",
                "kind": "execute",
                "title": "cargo test",
                "input": {"command": "cargo test"},
                "output": "test result: ok",
                "exit_code": 0,
            }),
        );
        let running = ToolCall {
            output: None,
            exit_code: None,
            input: Value::Null,
            ..call
        };
        round_trip(
            &item(ItemStatus::InProgress, ItemContent::ToolCall(running)),
            json!({"type": "tool_call", "name": "Bash", "kind": "execute", "title": "cargo test", "input": null}),
        );
    }

    #[test]
    fn diff_item_round_trips() {
        let diff = Diff {
            changes: vec![
                FileChange {
                    path: "src/lib.rs".into(),
                    change: FileChangeKind::Update,
                    new_path: Some("src/main.rs".into()),
                    diff: "@@ -1 +1 @@\n-a\n+b\n".into(),
                },
                FileChange {
                    path: "README.md".into(),
                    change: FileChangeKind::Add,
                    new_path: None,
                    diff: "@@ -0,0 +1 @@\n+hi\n".into(),
                },
            ],
            output: None,
        };
        round_trip(
            &item(ItemStatus::Pending, ItemContent::Diff(diff)),
            json!({
                "type": "diff",
                "changes": [
                    {"path": "src/lib.rs", "change": "update", "new_path": "src/main.rs", "diff": "@@ -1 +1 @@\n-a\n+b\n"},
                    {"path": "README.md", "change": "add", "diff": "@@ -0,0 +1 @@\n+hi\n"},
                ],
            }),
        );
    }

    #[test]
    fn todo_list_item_round_trips() {
        let list = TodoList {
            entries: vec![
                TodoEntry {
                    text: "Run the tests".into(),
                    status: TodoStatus::InProgress,
                    active_text: Some("Running the tests".into()),
                    phase: Some("Verify".into()),
                },
                TodoEntry {
                    text: "Commit".into(),
                    status: TodoStatus::Pending,
                    active_text: None,
                    phase: None,
                },
            ],
            explanation: Some("Tests come first.".into()),
        };
        round_trip(
            &item(ItemStatus::Completed, ItemContent::TodoList(list)),
            json!({
                "type": "todo_list",
                "entries": [
                    {"text": "Run the tests", "status": "in_progress", "active_text": "Running the tests", "phase": "Verify"},
                    {"text": "Commit", "status": "pending"},
                ],
                "explanation": "Tests come first.",
            }),
        );
    }

    #[test]
    fn approval_item_round_trips_pending_and_decided() {
        let wire_prompt = json!({
            "call": "it-0",
            "tool": "Bash",
            "title": "cargo test",
            "options": [{"id": "allow", "label": "Allow", "kind": "allow_once"}],
            "scopes": [{"type": "once"}],
        });
        let pending = Approval {
            prompt: prompt(),
            decision: None,
        };
        round_trip(
            &item(ItemStatus::Pending, ItemContent::Approval(pending)),
            json!({"type": "approval", "prompt": wire_prompt}),
        );
        let decided = Approval {
            prompt: prompt(),
            decision: Some(ApprovalDecision {
                option: "allow".into(),
                scope: ApprovalScope::Task {
                    target: RuleTarget::Call {
                        tool: "Bash".into(),
                        input: json!({"command": "cargo test"}),
                    },
                },
                rule: Some("rule-9".into()),
            }),
        };
        round_trip(
            &item(ItemStatus::Completed, ItemContent::Approval(decided)),
            json!({
                "type": "approval",
                "prompt": wire_prompt,
                "decision": {
                    "option": "allow",
                    "scope": {"type": "task", "target": {"type": "call", "tool": "Bash", "input": {"command": "cargo test"}}},
                    "rule": "rule-9",
                },
            }),
        );
    }

    #[test]
    fn ask_form_item_round_trips() {
        let form = AskForm {
            questions: vec![Question {
                id: "q1".into(),
                header: Some("Runner".into()),
                text: "Which test runner?".into(),
                choices: vec![
                    Choice {
                        id: "nextest".into(),
                        label: "nextest".into(),
                        description: Some("Runs tests in parallel processes".into()),
                    },
                    Choice {
                        id: "cargo".into(),
                        label: "cargo test".into(),
                        description: None,
                    },
                ],
                multiple: false,
                recommended: vec!["nextest".into()],
                free_text: true,
            }],
            answers: Some(vec![Answer {
                question: "q1".into(),
                choices: vec!["nextest".into()],
                text: None,
            }]),
        };
        round_trip(
            &item(ItemStatus::Completed, ItemContent::AskForm(form)),
            json!({
                "type": "ask_form",
                "questions": [{
                    "id": "q1",
                    "header": "Runner",
                    "text": "Which test runner?",
                    "choices": [
                        {"id": "nextest", "label": "nextest", "description": "Runs tests in parallel processes"},
                        {"id": "cargo", "label": "cargo test"},
                    ],
                    "multiple": false,
                    "recommended": ["nextest"],
                    "free_text": true,
                }],
                "answers": [{"question": "q1", "choices": ["nextest"]}],
            }),
        );
    }

    #[test]
    fn thread_with_turns_round_trips() {
        let thread = Thread {
            id: "th-01".into(),
            model: Some("opus".into()),
            thinking: Some("high".into()),
            mode: Some(Mode::Plan),
            turns: vec![Turn {
                id: "tu-1".into(),
                status: TurnStatus::Completed,
                model: Some("opus".into()),
                thinking: Some("high".into()),
                mode: Some(Mode::Plan),
                usage: Some(Usage {
                    input_tokens: 1200,
                    cached_input_tokens: 1000,
                    output_tokens: 80,
                    context_tokens: Some(1280),
                    context_window: Some(200_000),
                    cost_usd: Some(0.25),
                }),
                error: None,
                items: vec![item(
                    ItemStatus::Completed,
                    ItemContent::AgentMessage { text: "Hi".into() },
                )],
            }],
        };
        let wire = json!({
            "id": "th-01",
            "model": "opus",
            "thinking": "high",
            "mode": "plan",
            "turns": [{
                "id": "tu-1",
                "status": "completed",
                "model": "opus",
                "thinking": "high",
                "mode": "plan",
                "usage": {
                    "input_tokens": 1200,
                    "cached_input_tokens": 1000,
                    "output_tokens": 80,
                    "context_tokens": 1280,
                    "context_window": 200_000,
                    "cost_usd": 0.25,
                },
                "items": [{"id": "it-1", "status": "completed", "content": {"type": "agent_message", "text": "Hi"}}],
            }],
        });
        assert_eq!(serde_json::to_value(&thread).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Thread>(wire).unwrap(), thread);
    }

    #[test]
    fn failed_turn_without_items_round_trips() {
        let turn = Turn {
            id: "tu-2".into(),
            status: TurnStatus::Failed,
            model: None,
            thinking: None,
            mode: None,
            usage: None,
            error: Some("rate limited".into()),
            items: Vec::new(),
        };
        let wire = json!({"id": "tu-2", "status": "failed", "error": "rate limited"});
        assert_eq!(serde_json::to_value(&turn).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Turn>(wire).unwrap(), turn);
    }

    #[test]
    fn unknown_members_are_ignored() {
        let wire = json!({
            "id": "tu-1",
            "status": "in_progress",
            "later": 1,
            "items": [{
                "id": "it-1",
                "status": "in_progress",
                "later": true,
                "content": {"type": "tool_call", "name": "Read", "kind": "read", "title": "a.rs", "input": null, "later": "x"},
            }],
        });
        let turn: Turn = serde_json::from_value(wire).unwrap();
        assert!(matches!(
            turn.items[0].content,
            ItemContent::ToolCall(ToolCall {
                kind: ToolKind::Read,
                ..
            })
        ));
    }

    #[test]
    fn unknown_item_kind_decodes_as_unsupported_and_cannot_be_sent() {
        let wire = json!({"id": "it-1", "status": "completed", "content": {"type": "subagent", "name": "x"}});
        let item: Item = serde_json::from_value(wire).unwrap();
        assert_eq!(item.content, ItemContent::Unsupported);
        assert!(serde_json::to_value(&item).is_err());
        let schema = serde_json::to_value(schemars::schema_for!(ItemContent)).unwrap();
        assert!(!schema.to_string().contains("unsupported"));
    }

    #[test]
    fn unknown_tool_kind_decodes_as_other() {
        let kind: ToolKind = serde_json::from_value(json!("switch_mode")).unwrap();
        assert_eq!(kind, ToolKind::Other);
    }

    #[test]
    fn unknown_closed_values_are_rejected() {
        assert!(serde_json::from_value::<ItemStatus>(json!("declined")).is_err());
        assert!(serde_json::from_value::<TurnStatus>(json!("paused")).is_err());
        assert!(serde_json::from_value::<TodoStatus>(json!("blocked")).is_err());
        assert!(serde_json::from_value::<FileChangeKind>(json!("copy")).is_err());
    }
}
