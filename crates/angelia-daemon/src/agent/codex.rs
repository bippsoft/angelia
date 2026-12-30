//! The Codex adapter, which drives `codex app-server` over stdio under
//! ADR 0016 and ADR 0071.
//!
//! The first turn of a task starts the App Server through the
//! [`Supervisor`], runs `initialize`, and starts a Codex thread in the task
//! workspace with the approval policy `on-request`, approvals reviewed by
//! the user and the sandbox `workspace-write`. Each Angelia turn is one
//! `turn/start` on that thread. A process that exited is started again on
//! the next turn, and it resumes the same Codex thread with
//! `thread/resume`.
//!
//! The reader of standard output maps what the server sends onto the
//! Thread, Turn and Item model through the task's [`Recorder`]. Turns map
//! one to one, and each Codex item becomes one Angelia item with an id the
//! recorder hands out. A file change becomes a `diff` item, a command, an
//! MCP tool call, a dynamic tool call or a web search becomes a `tool_call`
//! item, and the plan of a turn becomes one `todo_list` item that each
//! update replaces.
//!
//! An approval the server requests becomes an `approval/request` to the
//! clients and an `approval` item, and a request for user input becomes an
//! `ask/request` and an `ask_form` item. The task reports `waiting` while
//! any of them is open. When the server withdraws a request, as it does on
//! `turn/interrupt`, the client request is dropped and its item fails.
//!
//! The App Server stays up between turns, so no exit moves the task to
//! `review` when a turn ends. The adapter reports `review` before each
//! `turn/completed` and `running` when a later turn starts on the same
//! process.
//!
//! Each turn carries the model, the reasoning effort and the mode the task
//! chose last, under ADR 0060 and ADR 0080. Plan only sends the `readOnly`
//! sandbox policy with the turn, and the adapter declines every file change
//! approval of such a turn without asking, records it as an answered
//! approval item and reports it to the coordinator for the audit log.
//! [`models`] asks an App Server started for no task what `model/list`
//! reports, for `harness/list`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use angelia_codex_protocol as codex;
use angelia_protocol::agent::AgentStop;
use angelia_protocol::approval::{
    ApprovalDecision, ApprovalDeclined, ApprovalParams, ApprovalPrompt, ApprovalScope,
    DeclineReason, RuleCall,
};
use angelia_protocol::ask::AskParams;
use angelia_protocol::harness::HarnessModel;
use angelia_protocol::method::{ApprovalDeclinedNotice, AskRequest, TurnStartParams};
use angelia_protocol::session::{
    Approval, AskForm, Item, ItemContent, ItemId, ItemStatus, Mode, TodoEntry, TodoList,
    TodoStatus, Turn, TurnId, TurnStatus, Usage,
};
use angelia_protocol::task::{TaskId, TaskState};
use angelia_protocol::{ErrorObject, error_code};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;

use super::{Agent, Exit, Launch, Supervisor};
use crate::approval;
use crate::session::{Adapter, Recorder, TurnContext};

mod map;

#[cfg(test)]
use map::relative;
use map::{
    changes, command_call, command_decision, command_prompt, content, file_change_call,
    file_change_decision, file_change_prompt, harness_model, input_answers, item_id, questions,
    roots,
};

/// The name the daemon gives the App Server in `initialize`.
const CLIENT_NAME: &str = "angelia-daemon";

/// The Codex adapter of one task.
pub fn adapter(supervisor: Supervisor, recorder: Recorder) -> Arc<dyn Adapter> {
    Arc::new(Codex {
        supervisor,
        recorder,
        server: tokio::sync::Mutex::new(None),
        thread: Mutex::new(None),
        choice: Mutex::default(),
    })
}

struct Codex {
    supervisor: Supervisor,
    recorder: Recorder,
    /// The running App Server, absent before the first turn.
    server: tokio::sync::Mutex<Option<Arc<Server>>>,
    /// The Codex thread of the task once one started, which a new process
    /// resumes.
    thread: Mutex<Option<String>>,
    /// The model, effort and mode the task's turns chose last, which every
    /// later turn carries again, also to a new process.
    choice: Mutex<Choice>,
}

/// What the turns of a task chose. Each member is absent until a turn names
/// it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    model: Option<String>,
    thinking: Option<String>,
    mode: Option<Mode>,
}

impl Choice {
    /// This choice with what `params` names in place of it.
    fn with(&self, params: &TurnStartParams) -> Choice {
        Choice {
            model: params.model.clone().or_else(|| self.model.clone()),
            thinking: params.thinking.clone().or_else(|| self.thinking.clone()),
            mode: params.mode.or(self.mode),
        }
    }

    fn plan(&self) -> bool {
        self.mode == Some(Mode::Plan)
    }
}

#[async_trait::async_trait]
impl Adapter for Codex {
    async fn turn(
        &self,
        context: TurnContext,
        params: TurnStartParams,
    ) -> Result<TurnId, ErrorObject> {
        let choice = self.lock_choice().with(&params);
        let server = self.server(&context).await?;
        // The override of a turn holds for later turns, so a build turn
        // after a plan turn sets the thread's own sandbox again.
        let sandbox_policy = if choice.plan() {
            Some(codex::SandboxPolicy::ReadOnly {
                network_access: None,
            })
        } else if server.read_only.load(Ordering::Acquire) {
            Some(codex::SandboxPolicy::WorkspaceWrite {
                exclude_slash_tmp: None,
                exclude_tmpdir_env_var: None,
                network_access: None,
                writable_roots: None,
            })
        } else {
            None
        };
        let request = codex::TurnStartParams {
            approval_policy: None,
            approvals_reviewer: None,
            client_user_message_id: None,
            cwd: None,
            disabled_plugin_ids: None,
            effort: choice.thinking.clone(),
            input: vec![codex::UserInput::Text {
                text: params.text,
                text_elements: None,
            }],
            model: choice.model.clone(),
            output_schema: None,
            parent_turn_id: None,
            personality: None,
            root_turn_id: None,
            sandbox_policy,
            service_tier: None,
            service_tier_for_turn: None,
            summary: None,
            thread_id: server.thread().to_owned(),
            tool_output: None,
            turn_trigger: None,
        };
        if let Some(reason) = refusal(
            request.approval_policy.as_ref(),
            request.approvals_reviewer,
            None,
            request.sandbox_policy.as_ref(),
        ) {
            return Err(refused(reason));
        }
        // The turn is recorded with the choice, and a request of the turn
        // that arrives before its result is already handled in its mode.
        // The thread's own model and effort stand until a turn names others.
        let before = server.chosen();
        server.choose(Choice {
            model: choice.model.clone().or_else(|| before.model.clone()),
            thinking: choice.thinking.clone().or_else(|| before.thinking.clone()),
            mode: choice.mode,
        });
        let read_only = request
            .sandbox_policy
            .as_ref()
            .map(|policy| matches!(policy, codex::SandboxPolicy::ReadOnly { .. }));
        let started: Result<codex::TurnStartResponse, ErrorObject> = server
            .call(|id| codex::ClientRequest::TurnStart {
                id,
                params: request,
            })
            .await;
        let started = match started {
            Ok(started) => started,
            Err(error) => {
                server.choose(before);
                return Err(error);
            }
        };
        if let Some(read_only) = read_only {
            server.read_only.store(read_only, Ordering::Release);
        }
        *self.lock_choice() = choice;
        Ok(server.turn(&started.turn.id))
    }

    async fn interrupt(&self, turn: &TurnId) -> Result<(), ErrorObject> {
        let server = self.server.lock().await.clone();
        let running = server.filter(|server| server.alive());
        let Some(server) = running else {
            return Err(not_running(turn));
        };
        let codex_turn = server
            .lock()
            .turns
            .iter()
            .find(|(_, entry)| {
                &entry.turn.id == turn && entry.turn.status == TurnStatus::InProgress
            })
            .map(|(id, _)| id.clone())
            .ok_or_else(|| not_running(turn))?;
        let params = codex::TurnInterruptParams {
            thread_id: server.thread().to_owned(),
            turn_id: codex_turn,
        };
        let _: codex::TurnInterruptResponse = server
            .call(|id| codex::ClientRequest::TurnInterrupt { id, params })
            .await?;
        Ok(())
    }
}

impl Codex {
    /// The running App Server, started and joined to the task's Codex
    /// thread when none runs.
    async fn server(&self, context: &TurnContext) -> Result<Arc<Server>, ErrorObject> {
        let mut slot = self.server.lock().await;
        if let Some(server) = slot.as_ref().filter(|server| server.alive()) {
            // The App Server outlives its turns, so the task left `running`
            // when the last one ended. The supervisor reports a new process.
            self.supervisor
                .report(&context.workspace.task, TaskState::Running);
            return Ok(Arc::clone(server));
        }
        let launch = Launch {
            agent: Agent::Codex,
            args: vec!["app-server".to_owned()],
            env: BTreeMap::new(),
        };
        let io = self
            .supervisor
            .start(&launch, &context.workspace, &context.environment)
            .map_err(|error| error.to_error_object())?;
        let root = &context.workspace.path;
        let server = Arc::new(Server {
            task: context.workspace.task.clone(),
            roots: roots(root),
            stdin: tokio::sync::Mutex::new(io.stdin),
            next: AtomicI64::new(0),
            calls: Mutex::default(),
            alive: AtomicBool::new(true),
            plan: AtomicBool::new(false),
            read_only: AtomicBool::new(false),
            thread: OnceLock::new(),
            state: Mutex::default(),
            recorder: self.recorder.clone(),
            supervisor: self.supervisor.clone(),
        });
        tokio::spawn(read(Arc::clone(&server), io.stdout, io.exit));
        *slot = Some(Arc::clone(&server));

        let previous = self.lock_thread().clone();
        let thread = match server.join(root, previous.as_deref()).await {
            Ok(thread) => thread,
            Err(error) => {
                // A server that cannot join the thread is of no use to the
                // next turn either. A stop for a restart reports no state,
                // and the task moved to `running` when the process started.
                drop(slot);
                let task = &context.workspace.task;
                let _ = self.supervisor.stop(task, AgentStop::Restart).await;
                self.supervisor.report(task, TaskState::Review);
                return Err(error);
            }
        };
        *self.lock_thread() = Some(thread);
        Ok(server)
    }

    fn lock_thread(&self) -> MutexGuard<'_, Option<String>> {
        self.thread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_choice(&self) -> MutexGuard<'_, Choice> {
        self.choice.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One `codex app-server` process and what the adapter knows of it.
struct Server {
    task: TaskId,
    /// The workspace path and its canonical form, which file change paths
    /// are made relative to.
    roots: Vec<String>,
    stdin: tokio::sync::Mutex<ChildStdin>,
    next: AtomicI64,
    /// The daemon's requests waiting for the server's answer.
    calls: Mutex<HashMap<i64, oneshot::Sender<Result<Value, ErrorObject>>>>,
    /// Whether standard output is still open.
    alive: AtomicBool,
    /// Whether the turn that runs is in Plan only, so its file changes are
    /// declined without asking.
    plan: AtomicBool,
    /// Whether the last sandbox policy a turn sent is `readOnly`, which
    /// holds for later turns until one sends another.
    read_only: AtomicBool,
    /// The Codex thread the server runs the turns on.
    thread: OnceLock<String>,
    state: Mutex<State>,
    recorder: Recorder,
    supervisor: Supervisor,
}

/// The mapping between the Codex thread and the Angelia one.
#[derive(Default)]
struct State {
    /// Each Codex turn by its id.
    turns: HashMap<String, TurnEntry>,
    /// The Angelia item of each Codex item, by the Codex item id.
    items: HashMap<String, (TurnId, Item)>,
    /// The server requests waiting for a client, by their request id.
    open: HashMap<String, Open>,
    /// The model the thread runs on.
    model: Option<String>,
    /// The reasoning effort the thread runs with.
    thinking: Option<String>,
    /// The mode a turn chose last.
    mode: Option<Mode>,
}

struct TurnEntry {
    turn: Turn,
    /// The `todo_list` item of the turn's plan.
    plan: Option<ItemId>,
}

/// A server request that waits for a client.
struct Open {
    turn: TurnId,
    item: Item,
    abort: Option<AbortHandle>,
}

impl Server {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn thread(&self) -> &str {
        self.thread.get().map_or("", String::as_str)
    }

    /// The model, effort and mode the next turn is recorded with.
    fn chosen(&self) -> Choice {
        let state = self.lock();
        Choice {
            model: state.model.clone(),
            thinking: state.thinking.clone(),
            mode: state.mode,
        }
    }

    /// Records the turns that start from now with `choice`, and handles
    /// their requests in its mode.
    fn choose(&self, choice: Choice) {
        self.plan.store(choice.plan(), Ordering::Release);
        let mut state = self.lock();
        state.model = choice.model;
        state.thinking = choice.thinking;
        state.mode = choice.mode;
    }

    /// Runs `initialize` and starts or resumes the Codex thread in `root`.
    async fn join(&self, root: &str, previous: Option<&str>) -> Result<String, ErrorObject> {
        let params = codex::InitializeParams {
            capabilities: None,
            client_info: codex::ClientInfo {
                name: CLIENT_NAME.to_owned(),
                title: None,
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
        };
        let _: codex::InitializeResponse = self
            .call(|id| codex::ClientRequest::Initialize { id, params })
            .await?;
        self.send(&codex::ClientNotification::Initialized).await?;

        let (thread, model, effort) = match previous {
            None => {
                let params = thread_start(root);
                check(
                    params.approval_policy.as_ref(),
                    params.approvals_reviewer,
                    params.sandbox,
                )?;
                let started: codex::ThreadStartResponse = self
                    .call(|id| codex::ClientRequest::ThreadStart { id, params })
                    .await?;
                (started.thread.id, started.model, started.reasoning_effort)
            }
            Some(previous) => {
                let params = thread_resume(root, previous);
                check(
                    params.approval_policy.as_ref(),
                    params.approvals_reviewer,
                    params.sandbox,
                )?;
                let resumed: codex::ThreadResumeResponse = self
                    .call(|id| codex::ClientRequest::ThreadResume { id, params })
                    .await?;
                (resumed.thread.id, resumed.model, resumed.reasoning_effort)
            }
        };
        let _ = self.thread.set(thread.clone());
        {
            let mut state = self.lock();
            state.model = Some(model);
            state.thinking = effort;
        }
        Ok(thread)
    }

    /// Sends a request built by `request` and waits for its result.
    async fn call<R: DeserializeOwned>(
        &self,
        request: impl FnOnce(codex::RequestId) -> codex::ClientRequest,
    ) -> Result<R, ErrorObject> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        if !self.alive() {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(exited());
        }
        self.send(&request(codex::RequestId::Integer(id))).await?;
        let result = receiver.await.map_err(|_| exited())??;
        serde_json::from_value(result).map_err(|error| {
            ErrorObject::new(
                error_code::INTERNAL_ERROR,
                format!("codex answered with an unexpected result: {error}"),
            )
        })
    }

    /// Writes one line to the server.
    async fn send(&self, message: &impl Serialize) -> Result<(), ErrorObject> {
        let mut line = serde_json::to_vec(message)
            .map_err(|error| ErrorObject::new(error_code::INTERNAL_ERROR, error.to_string()))?;
        line.push(b'\n');
        let mut stdin = self.stdin.lock().await;
        let written = async {
            stdin.write_all(&line).await?;
            stdin.flush().await
        };
        written.await.map_err(|_| exited())
    }

    /// Answers the server request `id` with `result`.
    async fn reply(&self, id: &codex::RequestId, result: impl Serialize) {
        let result = serde_json::to_value(result).unwrap_or(Value::Null);
        // A server that went away has nothing left to answer.
        let _ = self.send(&json!({"id": id, "result": result})).await;
    }

    /// The Angelia turn of the Codex turn `id`, recorded as started the
    /// first time either the result of `turn/start` or `turn/started`
    /// names it.
    fn turn(&self, id: &str) -> TurnId {
        let mut state = self.lock();
        self.turn_in(&mut state, id)
    }

    fn turn_in(&self, state: &mut State, id: &str) -> TurnId {
        if let Some(entry) = state.turns.get(id) {
            return entry.turn.id.clone();
        }
        let turn = Turn {
            id: self.recorder.turn_id(),
            status: TurnStatus::InProgress,
            model: state.model.clone(),
            thinking: state.thinking.clone(),
            mode: state.mode,
            usage: None,
            error: None,
            items: Vec::new(),
        };
        self.recorder.turn_started(&turn);
        let id_of = turn.id.clone();
        state
            .turns
            .insert(id.to_owned(), TurnEntry { turn, plan: None });
        id_of
    }

    /// Records the Codex item `item` of `turn`, as started or as updated.
    fn item(&self, turn: &str, item: &codex::ThreadItem, completed: bool) {
        let Some((status, content)) = content(&item.variant, completed, &self.roots) else {
            return;
        };
        let codex_id = item_id(&item.variant);
        let mut state = self.lock();
        let turn = self.turn_in(&mut state, turn);
        match state.items.get_mut(&codex_id) {
            Some((turn, stored)) => {
                stored.status = status;
                stored.content = content;
                self.recorder.item_updated(turn, stored);
            }
            None => {
                let stored = Item {
                    id: self.recorder.item_id(),
                    status,
                    content,
                };
                self.recorder.item_started(&turn, &stored);
                state.items.insert(codex_id, (turn, stored));
            }
        }
    }

    /// Appends `text` to the Codex item `item`.
    fn delta(&self, item: &str, text: &str) {
        let mut state = self.lock();
        let Some((turn, stored)) = state.items.get_mut(item) else {
            return;
        };
        match &mut stored.content {
            ItemContent::AgentMessage { text: whole } | ItemContent::Thinking { text: whole } => {
                whole.push_str(text);
            }
            ItemContent::ToolCall(call) => call.output.get_or_insert_default().push_str(text),
            _ => return,
        }
        self.recorder.item_delta(turn, &stored.id, text);
    }

    /// Changes the status of the Codex item `item`, as an approval does to
    /// the call it waits on.
    fn item_status(&self, state: &mut State, item: &str, status: ItemStatus) {
        if let Some((turn, stored)) = state.items.get_mut(item)
            && stored.status != status
        {
            stored.status = status;
            self.recorder.item_updated(turn, stored);
        }
    }

    fn plan(&self, update: codex::TurnPlanUpdatedNotification) {
        let list = TodoList {
            entries: update
                .plan
                .into_iter()
                .map(|step| TodoEntry {
                    text: step.step,
                    status: match step.status {
                        codex::TurnPlanStepStatus::Pending => TodoStatus::Pending,
                        codex::TurnPlanStepStatus::InProgress => TodoStatus::InProgress,
                        codex::TurnPlanStepStatus::Completed => TodoStatus::Completed,
                    },
                    active_text: None,
                    phase: None,
                })
                .collect(),
            explanation: update.explanation,
        };
        let mut state = self.lock();
        let turn = self.turn_in(&mut state, &update.turn_id);
        let Some(entry) = state.turns.get_mut(&update.turn_id) else {
            return;
        };
        let started = entry.plan.is_none();
        let id = entry.plan.get_or_insert_with(|| self.recorder.item_id());
        let item = Item {
            id: id.clone(),
            status: ItemStatus::Completed,
            content: ItemContent::TodoList(list),
        };
        if started {
            self.recorder.item_started(&turn, &item);
        } else {
            self.recorder.item_updated(&turn, &item);
        }
    }

    fn usage(&self, update: &codex::ThreadTokenUsageUpdatedNotification) {
        let last = &update.token_usage.last;
        let count = |value: i64| u64::try_from(value).unwrap_or_default();
        let usage = Usage {
            input_tokens: count(last.input_tokens),
            cached_input_tokens: count(last.cached_input_tokens),
            output_tokens: count(last.output_tokens),
            context_tokens: Some(count(last.total_tokens)),
            context_window: update.token_usage.model_context_window.map(count),
            cost_usd: None,
        };
        if let Some(entry) = self.lock().turns.get_mut(&update.turn_id) {
            entry.turn.usage = Some(usage);
        }
    }

    /// Keeps the message of an error the server will not retry for the
    /// turn's end.
    fn error(&self, error: &codex::ErrorNotification) {
        if error.will_retry {
            return;
        }
        if let Some(entry) = self.lock().turns.get_mut(&error.turn_id) {
            entry.turn.error = Some(error.error.message.clone());
        }
    }

    fn turn_completed(&self, codex_turn: &codex::Turn) {
        let mut state = self.lock();
        self.turn_in(&mut state, &codex_turn.id);
        let Some(entry) = state.turns.get_mut(&codex_turn.id) else {
            return;
        };
        entry.turn.status = match codex_turn.status {
            codex::TurnStatus::Completed => TurnStatus::Completed,
            codex::TurnStatus::Interrupted => TurnStatus::Interrupted,
            codex::TurnStatus::Failed => TurnStatus::Failed,
            codex::TurnStatus::InProgress => return,
        };
        if entry.turn.status == TurnStatus::Failed {
            if let Some(error) = &codex_turn.error {
                entry.turn.error = Some(error.message.clone());
            }
        } else {
            entry.turn.error = None;
        }
        // The process goes on after the turn, so no exit reports `review`.
        self.supervisor.report(&self.task, TaskState::Review);
        self.recorder.turn_completed(&entry.turn);
    }

    /// Ends every turn still in progress after the server exited.
    fn exited(&self, exit: Option<&Exit>) {
        let how = match exit.map(|exit| (exit.code, exit.signal)) {
            Some((Some(code), _)) => format!("codex exited with status {code}"),
            Some((None, Some(signal))) => format!("codex exited on signal {signal}"),
            _ => "codex exited".to_owned(),
        };
        let mut state = self.lock();
        for (_, open) in state.open.drain() {
            if let Some(abort) = open.abort {
                abort.abort();
            }
            let item = Item {
                status: ItemStatus::Failed,
                ..open.item
            };
            self.recorder.item_updated(&open.turn, &item);
        }
        for entry in state.turns.values_mut() {
            if entry.turn.status == TurnStatus::InProgress {
                entry.turn.status = TurnStatus::Failed;
                entry.turn.error = Some(how.clone());
                self.recorder.turn_completed(&entry.turn);
            }
        }
    }
}

/// The params of `thread/start` in the workspace `root`.
fn thread_start(root: &str) -> codex::ThreadStartParams {
    codex::ThreadStartParams {
        approval_policy: Some(codex::AskForApproval::OnRequest),
        approvals_reviewer: Some(codex::ApprovalsReviewer::User),
        cwd: Some(root.to_owned()),
        sandbox: Some(codex::SandboxMode::WorkspaceWrite),
        ..codex::ThreadStartParams::default()
    }
}

/// The params of `thread/resume` for `thread` in the workspace `root`,
/// with the same policies as [`thread_start`].
fn thread_resume(root: &str, thread: &str) -> codex::ThreadResumeParams {
    codex::ThreadResumeParams {
        approval_policy: Some(codex::AskForApproval::OnRequest),
        approvals_reviewer: Some(codex::ApprovalsReviewer::User),
        base_instructions: None,
        config: None,
        cwd: Some(root.to_owned()),
        developer_instructions: None,
        exclude_turns: Some(true),
        model: None,
        model_provider: None,
        personality: None,
        sandbox: Some(codex::SandboxMode::WorkspaceWrite),
        service_tier: None,
        thread_id: thread.to_owned(),
    }
}

/// Why the policies of an App Server request would let Codex act without
/// the user, if they would. This is the rule ADR 0065 applies to the
/// command line, applied to the policies the App Server takes in its own
/// requests.
fn refusal(
    approval: Option<&codex::AskForApproval>,
    reviewer: Option<codex::ApprovalsReviewer>,
    sandbox: Option<codex::SandboxMode>,
    policy: Option<&codex::SandboxPolicy>,
) -> Option<String> {
    if let Some(codex::AskForApproval::Never) = approval {
        return Some("the approval policy `never` asks the user nothing".to_owned());
    }
    if let Some(codex::AskForApproval::Granular { .. }) = approval {
        return Some("a granular approval policy can skip the user".to_owned());
    }
    if matches!(
        reviewer,
        Some(codex::ApprovalsReviewer::AutoReview | codex::ApprovalsReviewer::GuardianSubagent)
    ) {
        return Some("approvals reviewed by anyone but the user skip the user".to_owned());
    }
    if sandbox == Some(codex::SandboxMode::DangerFullAccess)
        || matches!(
            policy,
            Some(
                codex::SandboxPolicy::DangerFullAccess
                    | codex::SandboxPolicy::ExternalSandbox { .. }
            )
        )
    {
        return Some("the sandbox is turned off".to_owned());
    }
    None
}

/// Refuses the thread policies when [`refusal`] finds a reason.
fn check(
    approval: Option<&codex::AskForApproval>,
    reviewer: Option<codex::ApprovalsReviewer>,
    sandbox: Option<codex::SandboxMode>,
) -> Result<(), ErrorObject> {
    refusal(approval, reviewer, sandbox, None).map_or(Ok(()), |reason| Err(refused(reason)))
}

fn refused(reason: String) -> ErrorObject {
    ErrorObject::new(
        error_code::AGENT_REFUSED,
        format!(
            "the codex request is refused, since {reason}, and no sandbox tier backs the agent"
        ),
    )
}

fn exited() -> ErrorObject {
    ErrorObject::new(
        error_code::INTERNAL_ERROR,
        "the codex app server exited before it answered",
    )
}

fn not_running(turn: &TurnId) -> ErrorObject {
    ErrorObject::new(
        error_code::INVALID_PARAMS,
        format!("the turn {turn} is not running"),
    )
}

/// Reads the server's standard output until it closes.
async fn read(server: Arc<Server>, stdout: ChildStdout, mut exit: watch::Receiver<Option<Exit>>) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                eprintln!(
                    "Ignored a line from the codex of task {}: {error}.",
                    server.task
                );
                continue;
            }
        };
        let method = message.get("method").and_then(Value::as_str);
        match (method, message.get("id")) {
            (None, Some(_)) => answered(&server, message),
            (Some(_), Some(_)) => requested(&server, message).await,
            (Some(method), None) => notified(&server, method, message.clone()),
            (None, None) => {}
        }
    }
    server.alive.store(false, Ordering::Release);
    // Dropping the senders fails every call still waiting.
    server
        .calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    let exit = exit
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|exit| exit.clone());
    server.exited(exit.as_ref());
}

/// Passes the response `message` to the call that waits for it.
fn answered(server: &Server, message: Value) {
    let Some(id) = message.get("id").and_then(Value::as_i64) else {
        return;
    };
    let Some(sender) = server
        .calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id)
    else {
        return;
    };
    let result = match message.get("error") {
        Some(error) => Err(ErrorObject::new(
            error_code::INTERNAL_ERROR,
            format!(
                "codex refused the request: {}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message")
            ),
        )),
        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    };
    let _ = sender.send(result);
}

/// Maps the notification `message` of `method` onto the thread.
fn notified(server: &Server, method: &str, message: Value) {
    use codex::ServerNotificationVariant as N;

    const HANDLED: [&str; 16] = [
        "error",
        "turn/started",
        "turn/completed",
        "turn/plan/updated",
        "thread/tokenUsage/updated",
        "item/started",
        "item/completed",
        "item/agentMessage/delta",
        "item/reasoning/summaryTextDelta",
        "item/reasoning/summaryPartAdded",
        "item/reasoning/textDelta",
        "item/commandExecution/outputDelta",
        "item/fileChange/patchUpdated",
        "item/mcpToolCall/progress",
        "serverRequest/resolved",
        "thread/started",
    ];
    if !HANDLED.contains(&method) {
        return;
    }
    let notification: codex::ServerNotification = match serde_json::from_value(message) {
        Ok(notification) => notification,
        Err(error) => {
            eprintln!(
                "Ignored a `{method}` from the codex of task {}: {error}.",
                server.task
            );
            return;
        }
    };
    match notification.variant {
        N::Error { params } => server.error(&params),
        N::TurnStarted { params } => {
            server.turn(&params.turn.id);
        }
        N::TurnCompleted { params } => server.turn_completed(&params.turn),
        N::TurnPlanUpdated { params } => server.plan(params),
        N::ThreadTokenUsageUpdated { params } => server.usage(&params),
        N::ItemStarted { params } => server.item(&params.turn_id, &params.item, false),
        N::ItemCompleted { params } => server.item(&params.turn_id, &params.item, true),
        N::ItemAgentMessageDelta { params } => server.delta(&params.item_id, &params.delta),
        N::ItemReasoningSummaryTextDelta { params } => {
            server.delta(&params.item_id, &params.delta);
        }
        N::ItemReasoningTextDelta { params } => server.delta(&params.item_id, &params.delta),
        N::ItemReasoningSummaryPartAdded { params } => {
            let started = server
                .lock()
                .items
                .get(&params.item_id)
                .is_some_and(|(_, item)| {
                    matches!(&item.content, ItemContent::Thinking { text } if !text.is_empty())
                });
            if started {
                server.delta(&params.item_id, "\n\n");
            }
        }
        N::ItemCommandExecutionOutputDelta { params } => {
            server.delta(&params.item_id, &params.delta);
        }
        N::ItemFileChangePatchUpdated { params } => {
            let mut state = server.lock();
            if let Some((turn, stored)) = state.items.get_mut(&params.item_id)
                && let ItemContent::Diff(diff) = &mut stored.content
            {
                diff.changes = changes(&params.changes, &server.roots);
                server.recorder.item_updated(turn, stored);
            }
        }
        N::ServerRequestResolved { params } => withdrawn(server, &params.request_id),
        _ => {}
    }
}

/// Fails the client request for the server request `id`, when one is
/// still open, since the server no longer waits for its answer.
fn withdrawn(server: &Server, id: &codex::RequestId) {
    let mut state = server.lock();
    let Some(open) = state.open.remove(&request_key(id)) else {
        return;
    };
    if let Some(abort) = open.abort {
        abort.abort();
    }
    let item = Item {
        status: ItemStatus::Failed,
        ..open.item
    };
    server.recorder.item_updated(&open.turn, &item);
    if state.open.is_empty() {
        server.supervisor.report(&server.task, TaskState::Running);
    }
}

fn request_key(id: &codex::RequestId) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

/// Handles the server request `message`. Approvals and questions wait for
/// a client in a task of their own, so the reader goes on.
async fn requested(server: &Arc<Server>, message: Value) {
    let id: codex::RequestId = match message.get("id").cloned().map(serde_json::from_value) {
        Some(Ok(id)) => id,
        _ => return,
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let request: codex::ServerRequest = match serde_json::from_value(message) {
        Ok(request) => request,
        Err(error) => {
            eprintln!(
                "Refused a `{method}` from the codex of task {}: {error}.",
                server.task
            );
            refuse(server, &id, &method).await;
            return;
        }
    };
    let pending = match request {
        codex::ServerRequest::ItemCommandExecutionRequestApproval { params, .. } => {
            Pending::Command(params)
        }
        codex::ServerRequest::ItemFileChangeRequestApproval { params, .. }
            if server.plan.load(Ordering::Acquire) =>
        {
            deny(server, &id, &params).await;
            return;
        }
        codex::ServerRequest::ItemFileChangeRequestApproval { params, .. } => {
            Pending::FileChange(params)
        }
        codex::ServerRequest::ItemToolRequestUserInput { params, .. } => Pending::Input(params),
        _ => {
            refuse(server, &id, &method).await;
            return;
        }
    };
    open(server, id, pending);
}

/// Declines the file change `params` of a Plan only turn without asking,
/// under ADR 0060. The approval item is recorded as answered with `decline`,
/// and `approval/declined` takes the denial to the coordinator's audit log.
async fn deny(
    server: &Server,
    id: &codex::RequestId,
    params: &codex::FileChangeRequestApprovalParams,
) {
    {
        let mut state = server.lock();
        let turn = server.turn_in(&mut state, &params.turn_id);
        let call = state
            .items
            .get(&params.item_id)
            .map(|(_, item)| item.clone());
        let item = Item {
            id: server.recorder.item_id(),
            status: ItemStatus::Completed,
            content: ItemContent::Approval(Approval {
                prompt: file_change_prompt(params, call.as_ref(), &file_change_call(call.as_ref())),
                decision: Some(ApprovalDecision {
                    option: "decline".to_owned(),
                    scope: ApprovalScope::Once,
                    rule: None,
                }),
            }),
        };
        server.recorder.item_started(&turn, &item);
        server
            .recorder
            .report::<ApprovalDeclinedNotice>(&ApprovalDeclined {
                task: server.task.clone(),
                item: item.id.clone(),
                reason: DeclineReason::PlanOnly,
            });
    }
    server
        .reply(
            id,
            codex::FileChangeRequestApprovalResponse {
                decision: codex::FileChangeApprovalDecision::Decline,
            },
        )
        .await;
    println!(
        "Declined a file change of task {} in Plan only.",
        server.task
    );
}

/// Answers a server request the adapter does not serve with an error, so
/// Codex goes on without it.
async fn refuse(server: &Server, id: &codex::RequestId, method: &str) {
    let error = json!({"code": error_code::METHOD_NOT_FOUND, "message": format!("the Angelia daemon does not serve `{method}`")});
    let _ = server.send(&json!({"id": id, "error": error})).await;
}

/// A server request that waits for a client.
enum Pending {
    Command(codex::CommandExecutionRequestApprovalParams),
    FileChange(codex::FileChangeRequestApprovalParams),
    Input(codex::ToolRequestUserInputParams),
}

/// Records the item of `pending`, reports the task waiting, and asks the
/// clients in a task of its own.
fn open(server: &Arc<Server>, id: codex::RequestId, pending: Pending) {
    let key = request_key(&id);
    let mut state = server.lock();
    let (turn_id, call) = match &pending {
        Pending::Command(params) => (params.turn_id.clone(), Some(params.item_id.clone())),
        Pending::FileChange(params) => (params.turn_id.clone(), Some(params.item_id.clone())),
        Pending::Input(params) => (params.turn_id.clone(), None),
    };
    let turn = server.turn_in(&mut state, &turn_id);
    let call_item = call
        .as_ref()
        .and_then(|call| state.items.get(call))
        .map(|(_, item)| item.clone());
    if let Some(call) = &call {
        server.item_status(&mut state, call, ItemStatus::Pending);
    }
    let item_id = server.recorder.item_id();
    let (content, rule) = match &pending {
        Pending::Command(params) => {
            let rule = command_call(params);
            let prompt = command_prompt(params, call_item.as_ref(), &rule);
            (approval_content(prompt), Some(rule))
        }
        Pending::FileChange(params) => {
            let rule = file_change_call(call_item.as_ref());
            let prompt = file_change_prompt(params, call_item.as_ref(), &rule);
            (approval_content(prompt), Some(rule))
        }
        Pending::Input(params) => (
            ItemContent::AskForm(AskForm {
                questions: questions(params),
                answers: None,
            }),
            None,
        ),
    };
    let item = Item {
        id: item_id,
        status: ItemStatus::Pending,
        content,
    };
    server.recorder.item_started(&turn, &item);
    if state.open.is_empty() {
        server.supervisor.report(&server.task, TaskState::Waiting);
    }
    state.open.insert(
        key.clone(),
        Open {
            turn: turn.clone(),
            item: item.clone(),
            abort: None,
        },
    );
    let task = tokio::spawn(ask(
        Arc::clone(server),
        id,
        key.clone(),
        turn,
        item,
        call,
        (pending, rule),
    ));
    if let Some(open) = state.open.get_mut(&key) {
        open.abort = Some(task.abort_handle());
    }
}

/// Asks the clients, records the answer and passes it to the server. The
/// pending request comes with the call an approval rule can answer.
async fn ask(
    server: Arc<Server>,
    id: codex::RequestId,
    key: String,
    turn: TurnId,
    item: Item,
    call: Option<String>,
    (pending, rule): (Pending, Option<RuleCall>),
) {
    let answer = match (&item.content, &rule) {
        (ItemContent::Approval(approval), Some(rule)) => {
            let params = ApprovalParams {
                turn: turn.clone(),
                item: item.id.clone(),
                prompt: approval.prompt.clone(),
            };
            Answer::Approval(approval::approve(&server.recorder, &params, rule).await)
        }
        (ItemContent::AskForm(form), _) => {
            let params = AskParams {
                turn: turn.clone(),
                item: item.id.clone(),
                questions: form.questions.clone(),
            };
            Answer::Ask(server.recorder.request::<AskRequest>(&params).await)
        }
        _ => return,
    };

    let Some(item) = settle(&server, &key, &turn, item, call.as_deref(), answer) else {
        return;
    };
    match pending {
        Pending::Command(params) => {
            let decision = command_decision(&item, &params);
            server
                .reply(
                    &id,
                    codex::CommandExecutionRequestApprovalResponse { decision },
                )
                .await;
        }
        Pending::FileChange(_) => {
            let decision = file_change_decision(&item);
            server
                .reply(&id, codex::FileChangeRequestApprovalResponse { decision })
                .await;
        }
        Pending::Input(params) => {
            let answers = input_answers(&params, &item);
            server
                .reply(&id, codex::ToolRequestUserInputResponse { answers })
                .await;
        }
    }
}

/// Records `answer` in `item` and returns the answered item, or `None`
/// when the server withdrew the request first. The request leaves the open
/// ones before the server hears the answer, so the `serverRequest/resolved`
/// that follows finds nothing to fail. An answer that names an option or a
/// scope the request did not offer, or a result that does not decode,
/// fails the item, and the server hears a decline. An error answer from a
/// client never arrives here, since it leaves the request waiting.
fn settle(
    server: &Server,
    key: &str,
    turn: &TurnId,
    item: Item,
    call: Option<&str>,
    answer: Answer,
) -> Option<Item> {
    let mut state = server.lock();
    state.open.remove(key)?;
    let (status, content, accepted) = match (answer, item.content) {
        (Answer::Approval(answer), ItemContent::Approval(approval)) => {
            let prompt = approval.prompt;
            let decision = answer.ok();
            let accepted = decision
                .as_ref()
                .is_some_and(|decision| decision.option.starts_with("accept"));
            let status = answered_status(decision.is_some());
            let content = ItemContent::Approval(Approval { prompt, decision });
            (status, content, accepted)
        }
        (Answer::Ask(answer), ItemContent::AskForm(form)) => {
            let answers = answer.ok().map(|answer| answer.answers);
            let status = answered_status(answers.is_some());
            let content = ItemContent::AskForm(AskForm {
                questions: form.questions,
                answers,
            });
            (status, content, false)
        }
        _ => return None,
    };
    let item = Item {
        id: item.id,
        status,
        content,
    };
    server.recorder.item_updated(turn, &item);
    if accepted && let Some(call) = call {
        server.item_status(&mut state, call, ItemStatus::InProgress);
    }
    if state.open.is_empty() {
        server.supervisor.report(&server.task, TaskState::Running);
    }
    Some(item)
}

fn approval_content(prompt: ApprovalPrompt) -> ItemContent {
    ItemContent::Approval(Approval {
        prompt,
        decision: None,
    })
}

fn answered_status(answered: bool) -> ItemStatus {
    if answered {
        ItemStatus::Completed
    } else {
        ItemStatus::Failed
    }
}

enum Answer {
    Approval(Result<ApprovalDecision, approval::Refused>),
    Ask(Result<angelia_protocol::ask::AskResponse, ErrorObject>),
}

/// The most pages of `model/list` the daemon reads, so a server that keeps
/// returning a cursor cannot hold `harness/list` forever.
const MODEL_PAGES: usize = 16;

/// The models the pinned `codex` reports, hidden ones included, read from
/// an App Server that `supervisor` starts in `dir` for no task with the
/// variables `env`. The process is killed once the list is read, or when
/// the caller drops the future.
pub async fn models(
    supervisor: &Supervisor,
    dir: &Path,
    env: BTreeMap<String, String>,
) -> Result<Vec<HarnessModel>, String> {
    let launch = Launch {
        agent: Agent::Codex,
        args: vec!["app-server".to_owned()],
        env,
    };
    let mut child = supervisor
        .probe(&launch, dir)
        .map_err(|error| error.to_string())?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("the codex app server has no pipes".to_owned());
    };
    let mut probe = Probe {
        stdin,
        lines: BufReader::new(stdout).lines(),
        next: 0,
    };
    let params = codex::InitializeParams {
        capabilities: None,
        client_info: codex::ClientInfo {
            name: CLIENT_NAME.to_owned(),
            title: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
    };
    let _: codex::InitializeResponse = probe
        .call(|id| codex::ClientRequest::Initialize { id, params })
        .await?;
    probe.send(&codex::ClientNotification::Initialized).await?;
    let mut models = Vec::new();
    let mut cursor = None;
    for _ in 0..MODEL_PAGES {
        let params = codex::ModelListParams {
            cursor: cursor.take(),
            include_hidden: Some(true),
            ..codex::ModelListParams::default()
        };
        let page: codex::ModelListResponse = probe
            .call(|id| codex::ClientRequest::ModelList { id, params })
            .await?;
        models.extend(page.data.into_iter().map(harness_model));
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    drop(probe);
    let _ = child.kill().await;
    Ok(models)
}

/// The pipes of an App Server that answers one request at a time.
struct Probe {
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
    next: i64,
}

impl Probe {
    async fn send(&mut self, message: &impl Serialize) -> Result<(), String> {
        let mut line = serde_json::to_vec(message).map_err(|error| error.to_string())?;
        line.push(b'\n');
        self.stdin
            .write_all(&line)
            .await
            .map_err(|error| format!("cannot write to the codex app server: {error}"))
    }

    /// Sends a request and reads lines until its answer, passing over the
    /// notifications the server sends meanwhile.
    async fn call<R: DeserializeOwned>(
        &mut self,
        request: impl FnOnce(codex::RequestId) -> codex::ClientRequest,
    ) -> Result<R, String> {
        let id = self.next;
        self.next += 1;
        self.send(&request(codex::RequestId::Integer(id))).await?;
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|error| format!("cannot read the codex app server: {error}"))?
                .ok_or("the codex app server exited before it answered")?;
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message.get("method").is_some() || message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error.get("message").and_then(Value::as_str);
                return Err(format!(
                    "codex refused the request: {}",
                    text.unwrap_or("no message")
                ));
            }
            let result = message.get("result").cloned().unwrap_or(Value::Null);
            return serde_json::from_value(result)
                .map_err(|error| format!("codex answered with an unexpected result: {error}"));
        }
    }
}

#[cfg(test)]
mod tests;
