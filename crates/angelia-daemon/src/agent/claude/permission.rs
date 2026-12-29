//! The permission prompt tool the daemon hosts for `claude`, under
//! ADR 0015 and ADR 0070.
//!
//! `claude` starts the MCP server that `--mcp-config` names, which is
//! `angelia-daemon mcp-relay` with the path of a Unix socket the adapter
//! listens on. The relay copies its standard input and output to the
//! socket, so the daemon itself serves MCP over it, one JSON message per
//! line. The server offers one tool, `approve`, which `claude` calls through
//! `--permission-prompt-tool` before each action its permission mode does
//! not allow.
//!
//! A call for `AskUserQuestion` becomes an `ask/request`, and its answers
//! return as an `allow` whose `updatedInput` holds an `answers` object keyed
//! by question text. Every other call becomes an `approval/request`. While
//! either waits the task is `waiting`. In Plan only a file change, or a call
//! that would leave the planning mode, is declined without asking and
//! reported with `approval/declined` under ADR 0083. A call that `claude` cancels, or one
//! still open when the connection closes, is withdrawn, and its item fails.
//!
//! Under ADR 0074 every call is answered before the tool timeout the adapter
//! gives `claude`. A call that no client answers in time is withdrawn and
//! denied with an interrupt, which ends the turn. While a call waits, the
//! server sends a progress notification each minute, which keeps the idle
//! timeout of the binary from ending it.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use angelia_protocol::ErrorObject;
use angelia_protocol::approval::{
    ApprovalDecision, ApprovalDeclined, ApprovalOption, ApprovalOptionKind, ApprovalParams,
    ApprovalPrompt, ApprovalScope, DeclineReason,
};
use angelia_protocol::ask::{AskParams, Choice, Question};
use angelia_protocol::method::{ApprovalDeclinedNotice, AskRequest, RequestMethod};
use angelia_protocol::session::{Approval, AskForm, Item, ItemContent, ItemStatus, TurnId};
use angelia_protocol::task::TaskState;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::stream::{self, Mapper};
use crate::agent::Supervisor;
use crate::approval::{self, Refused};
use crate::session::Recorder;

/// The name of the MCP server in `--mcp-config`.
pub const SERVER: &str = "angelia";

/// The name of the tool the server offers.
pub const TOOL: &str = "approve";

/// The MCP protocol version the server answers with when `claude` names
/// none.
const PROTOCOL_VERSION: &str = "2025-11-25";

/// The options an approval offers. Its scopes come from the approval rules
/// of ADR 0081.
const ALLOW: &str = "allow";
const DENY: &str = "deny";
const STOP: &str = "deny_and_stop";

/// How often the server reports progress on a call that waits for an
/// answer. The idle timeout of a stdio server in `claude` is 30 minutes.
const PROGRESS: Duration = Duration::from_secs(60);

/// What the server shares with the adapter.
pub struct Context {
    pub recorder: Recorder,
    pub supervisor: Supervisor,
    pub mapper: Arc<Mutex<Mapper>>,
    /// How long a call waits for a client before the server denies it.
    pub timeout: Duration,
}

impl Context {
    fn mapper(&self) -> MutexGuard<'_, Mapper> {
        self.mapper.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Serves the first connection to `listener` until it closes.
pub async fn serve(listener: UnixListener, context: Arc<Context>) {
    let Ok((stream, _)) = listener.accept().await else {
        return;
    };
    // One connection is all `claude` makes, and no later one is served.
    drop(listener);
    let (reader, mut writer) = stream.into_split();
    let (sender, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let writing = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            let mut line = message.to_string();
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    let mut calls: HashMap<String, AbortHandle> = HashMap::new();
    let mut handlers = tokio::task::JoinSet::new();
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (Some("tools/call"), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let token = params.pointer("/_meta/progressToken").cloned();
                let context = Arc::clone(&context);
                let sender = sender.clone();
                let reply_id = id.clone();
                let handle = handlers.spawn(async move {
                    let result = tokio::select! {
                        result = call(&context, &params) => result,
                        never = heartbeat(&sender, token, PROGRESS) => match never {},
                    };
                    let _ =
                        sender.send(json!({"jsonrpc": "2.0", "id": reply_id, "result": result}));
                });
                while handlers.try_join_next().is_some() {}
                calls.retain(|_, handle| !handle.is_finished());
                calls.insert(id.to_string(), handle);
            }
            (Some(method), Some(id)) => {
                let reply = match answer(method, message.get("params")) {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, text)) => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})
                    }
                };
                let _ = sender.send(reply);
            }
            (Some("notifications/cancelled"), None) => {
                let cancelled = message
                    .pointer("/params/requestId")
                    .map(Value::to_string)
                    .and_then(|id| calls.remove(&id));
                if let Some(handle) = cancelled {
                    handle.abort();
                }
            }
            // Other notifications and responses to requests the server
            // never sends.
            _ => {}
        }
    }
    // The open calls are withdrawn, and their guards fail their items.
    handlers.shutdown().await;
    drop(sender);
    let _ = writing.await;
}

/// The result of an MCP request other than `tools/call`.
fn answer(method: &str, params: Option<&Value>) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let version = params
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER, "version": env!("CARGO_PKG_VERSION")},
            }))
        }
        "tools/list" => Ok(json!({"tools": [{
            "name": TOOL,
            "description": "Asks the Angelia user to approve a tool call or answer the agent's questions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tool_name": {"type": "string"},
                    "input": {"type": "object"},
                    "tool_use_id": {"type": "string"},
                },
                "required": ["tool_name", "input"],
            },
        }]})),
        "ping" => Ok(json!({})),
        other => Err((-32601, format!("the method `{other}` is not available"))),
    }
}

/// The result of one `tools/call`, which is one text block holding the
/// decision as JSON.
async fn call(context: &Context, params: &Value) -> Value {
    let arguments = params.get("arguments").unwrap_or(&Value::Null);
    let decision = if params.get("name").and_then(Value::as_str) == Some(TOOL) {
        decide(context, arguments).await
    } else {
        deny("Angelia offers no such tool.")
    };
    json!({"content": [{"type": "text", "text": decision.to_string()}]})
}

fn deny(message: &str) -> Value {
    json!({"behavior": "deny", "message": message})
}

/// Reports progress on the call whose request named `token`, every `every`,
/// until the call ends and drops this future. A call without a token gets
/// no reports.
pub(super) async fn heartbeat(
    sender: &mpsc::UnboundedSender<Value>,
    token: Option<Value>,
    every: Duration,
) -> Infallible {
    let Some(token) = token else {
        return std::future::pending().await;
    };
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    let mut progress: u64 = 0;
    loop {
        ticks.tick().await;
        progress += 1;
        let _ = sender.send(json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {"progressToken": token, "progress": progress},
        }));
    }
}

/// Asks every client with a request of `M` and waits for the first answer
/// until the context's timeout. `None` means no answer came in time, and
/// the request is then withdrawn.
async fn wait<M: RequestMethod>(
    context: &Context,
    params: &M::Params,
) -> Option<Result<M::Result, ErrorObject>> {
    tokio::time::timeout(context.timeout, context.recorder.request::<M>(params))
        .await
        .ok()
}

/// The decision for a call that no client answered in time. It stops the
/// turn, so the task moves to `review` and does not wait on the next
/// prompt of an agent nobody watches.
fn expired() -> Value {
    json!({
        "behavior": "deny",
        "message": "No answer arrived in time, so the turn stops.",
        "interrupt": true,
    })
}

/// Fails the item of a request that ends without an answer, and keeps the
/// count of open requests that holds the task in `waiting`.
struct Open<'a> {
    context: &'a Context,
    turn: TurnId,
    item: Item,
    answered: bool,
}

impl<'a> Open<'a> {
    fn new(context: &'a Context, turn: TurnId, item: Item) -> Self {
        context.recorder.item_started(&turn, &item);
        let first = {
            let mut mapper = context.mapper();
            mapper.waiting += 1;
            mapper.waiting == 1
        };
        if first {
            context
                .supervisor
                .report(context.recorder.task(), TaskState::Waiting);
        }
        Self {
            context,
            turn,
            item,
            answered: false,
        }
    }

    fn answer(mut self, content: ItemContent) {
        self.item.status = ItemStatus::Completed;
        self.item.content = content;
        self.answered = true;
    }
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        if !self.answered {
            self.item.status = ItemStatus::Failed;
        }
        self.context.recorder.item_updated(&self.turn, &self.item);
        let (last, running) = {
            let mut mapper = self.context.mapper();
            mapper.waiting = mapper.waiting.saturating_sub(1);
            (mapper.waiting == 0, mapper.turn.is_some())
        };
        if last && running {
            self.context
                .supervisor
                .report(self.context.recorder.task(), TaskState::Running);
        }
    }
}

/// Asks the user and returns the decision `claude` reads.
async fn decide(context: &Context, arguments: &Value) -> Value {
    let tool = arguments
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let input = arguments.get("input").cloned().unwrap_or(Value::Null);
    let tool_use_id = arguments
        .get("tool_use_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let (turn, call, title, rule, plan) = {
        let mut mapper = context.mapper();
        let Some(turn) = mapper.turn.as_ref().map(|turn| turn.id.clone()) else {
            return deny("No turn of this task is running.");
        };
        let call = mapper.tool_item(&tool_use_id, &tool, &input);
        mapper.tool_status(&tool_use_id, ItemStatus::Pending);
        let rule = mapper.rule_call(&tool, &input);
        (turn, call, mapper.title(&tool, &input), rule, mapper.plan)
    };
    if tool == "AskUserQuestion" {
        return ask(context, turn, &input).await;
    }
    let declined = plan && super::PLAN_DISALLOWED.contains(&tool.as_str());

    let prompt = ApprovalPrompt {
        call,
        tool,
        title,
        reason: None,
        options: vec![
            ApprovalOption {
                id: ALLOW.into(),
                label: "Allow".into(),
                kind: ApprovalOptionKind::AllowOnce,
            },
            ApprovalOption {
                id: DENY.into(),
                label: "Deny".into(),
                kind: ApprovalOptionKind::RejectOnce,
            },
            ApprovalOption {
                id: STOP.into(),
                label: "Deny and stop".into(),
                kind: ApprovalOptionKind::RejectOnce,
            },
        ],
        scopes: approval::scopes(&rule),
    };
    if declined {
        return decline(context, &turn, prompt);
    }
    let item = Item {
        id: context.recorder.item_id(),
        status: ItemStatus::Pending,
        content: ItemContent::Approval(Approval {
            prompt: prompt.clone(),
            decision: None,
        }),
    };
    let params = ApprovalParams {
        turn: turn.clone(),
        item: item.id.clone(),
        prompt: prompt.clone(),
    };
    let open = Open::new(context, turn, item);
    let answer = approval::approve(&context.recorder, &params, &rule);
    let response = match tokio::time::timeout(context.timeout, answer).await {
        Ok(Ok(response)) => response,
        Ok(Err(Refused::NotOffered)) => {
            return deny("The answer named an option or scope the request did not offer.");
        }
        Ok(Err(Refused::Failed(error))) => {
            return deny(&format!("No answer reached the agent: {}", error.message));
        }
        Err(_) => return expired(),
    };
    let decision = match (response.option.as_str(), &response.rule) {
        (ALLOW, _) => json!({"behavior": "allow", "updatedInput": input}),
        (DENY, None) => deny("The user denied this tool call."),
        (DENY, Some(_)) => deny("An approval rule denied this tool call."),
        _ => json!({
            "behavior": "deny",
            "message": "The user denied this tool call and stopped the turn.",
            "interrupt": true,
        }),
    };
    let allowed = response.option == ALLOW;
    open.answer(ItemContent::Approval(Approval {
        prompt,
        decision: Some(response),
    }));
    if allowed {
        context
            .mapper()
            .tool_status(&tool_use_id, ItemStatus::InProgress);
    }
    decision
}

/// Declines a file change of a Plan only turn without asking, under
/// ADR 0080 and ADR 0083, or a call that would leave the planning mode. The
/// approval item is recorded as answered with `deny`, and
/// `approval/declined` takes the denial to the coordinator's audit log. No
/// rule is matched and no client is asked.
fn decline(context: &Context, turn: &TurnId, prompt: ApprovalPrompt) -> Value {
    let item = Item {
        id: context.recorder.item_id(),
        status: ItemStatus::Completed,
        content: ItemContent::Approval(Approval {
            prompt,
            decision: Some(ApprovalDecision {
                option: DENY.to_owned(),
                scope: ApprovalScope::Once,
                rule: None,
            }),
        }),
    };
    context.recorder.item_started(turn, &item);
    context
        .recorder
        .report::<ApprovalDeclinedNotice>(&ApprovalDeclined {
            task: context.recorder.task().clone(),
            item: item.id,
            reason: DeclineReason::PlanOnly,
        });
    println!(
        "Declined a file change of task {} in Plan only.",
        context.recorder.task()
    );
    deny("Plan only permits no file changes, so Angelia declined this call without asking.")
}

/// Asks the user the questions of an `AskUserQuestion` call.
async fn ask(context: &Context, turn: TurnId, input: &Value) -> Value {
    let asked: Vec<&Value> = input
        .get("questions")
        .and_then(Value::as_array)
        .map(|questions| questions.iter().collect())
        .unwrap_or_default();
    let text = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let questions: Vec<Question> = asked
        .iter()
        .enumerate()
        .map(|(index, question)| Question {
            id: format!("q{}", index + 1),
            header: question
                .get("header")
                .and_then(Value::as_str)
                .map(str::to_owned),
            text: text(question, "question"),
            choices: question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, option)| Choice {
                    id: format!("c{}", index + 1),
                    label: text(option, "label"),
                    description: option
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect(),
            multiple: question.get("multiSelect") == Some(&Value::Bool(true)),
            recommended: Vec::new(),
            free_text: true,
        })
        .collect();
    let item = Item {
        id: context.recorder.item_id(),
        status: ItemStatus::Pending,
        content: ItemContent::AskForm(AskForm {
            questions: questions.clone(),
            answers: None,
        }),
    };
    let params = AskParams {
        turn: turn.clone(),
        item: item.id.clone(),
        questions: questions.clone(),
    };
    let open = Open::new(context, turn, item);
    let response = match wait::<AskRequest>(context, &params).await {
        Some(Ok(response)) => response,
        Some(Err(error)) => {
            return deny(&format!("No answer reached the agent: {}", error.message));
        }
        None => return expired(),
    };
    let mut answers = Map::new();
    for answer in &response.answers {
        let Some(question) = questions
            .iter()
            .find(|question| question.id == answer.question)
        else {
            continue;
        };
        let mut parts: Vec<String> = answer
            .choices
            .iter()
            .filter_map(|id| question.choices.iter().find(|choice| choice.id == *id))
            .map(|choice| choice.label.clone())
            .collect();
        if let Some(own) = answer.text.as_deref().filter(|own| !own.is_empty()) {
            parts.push(own.to_owned());
        }
        answers.insert(question.text.clone(), Value::String(parts.join(", ")));
    }
    open.answer(ItemContent::AskForm(AskForm {
        questions,
        answers: Some(response.answers),
    }));
    json!({"behavior": "allow", "updatedInput": stream::answered(input, answers)})
}
