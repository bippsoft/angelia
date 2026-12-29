//! The stream-json lines of `claude` mapped onto the turns and items of
//! ADR 0008, under ADR 0070.
//!
//! The adapter reads only the members named here. Every other member of a
//! line, such as the `init` line's `apiKeySource` or a `result` line's
//! `permission_denials`, stays in the daemon, so the coordinator never sees
//! what the binary reports about its login under ADR 0015.

use std::collections::HashMap;

use angelia_protocol::approval::{RuleCall, is_relative_path};
use angelia_protocol::session::{
    Diff, FileChange, FileChangeKind, Item, ItemContent, ItemId, ItemStatus, TodoEntry, TodoList,
    TodoStatus, ToolCall, ToolKind, Turn, TurnId, TurnStatus, Usage,
};
use serde_json::{Value, json};

use angelia_protocol::task::TaskState;

use crate::agent::Supervisor;
use crate::session::Recorder;

/// The state of one `claude` process between its lines.
pub struct Mapper {
    recorder: Recorder,
    supervisor: Supervisor,
    /// The workspace path the agent runs in, and the `cwd` its `init` line
    /// reports, which can differ when the path holds a symbolic link.
    roots: Vec<String>,
    /// The turn that runs, once the adapter has sent its prompt.
    pub turn: Option<Turn>,
    /// Whether the daemon interrupted the running turn.
    pub interrupting: bool,
    /// The approvals and questions the user has not answered yet.
    pub waiting: usize,
    /// Whether the running turn is in Plan only.
    pub plan: bool,
    /// Why the daemon stopped a Plan only turn whose `init` line reported
    /// another permission mode, which fails the turn.
    mode_error: Option<String>,
    model: Option<String>,
    /// The session id the last line named.
    session_id: Option<String>,
    /// The cost the last `result` line reported, which counts from the
    /// start of the process.
    cost: f64,
    /// The text of a synthetic line that reported an API error.
    api_error: Option<String>,
    /// The text or thinking block that streams, until its `assistant` line
    /// arrives.
    open: Option<Item>,
    /// The item of each tool use, by its id.
    tools: HashMap<String, Tool>,
    /// The tasks of the task tool family, which the agent changes one call
    /// at a time.
    tasks: Vec<(String, TodoEntry)>,
}

/// One tool use of the running turn.
struct Tool {
    id: ItemId,
    name: String,
    input: Value,
    /// The status an approval set before the item started.
    status: Option<ItemStatus>,
    /// The item once it has started. The task tool family, questions and
    /// tool uses only an approval has seen so far have none.
    item: Option<Item>,
}

/// What the line `line` did to the running turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// The turn goes on, or no turn runs.
    Continue,
    /// The line ended the turn.
    Ended,
}

impl Mapper {
    pub fn new(recorder: Recorder, supervisor: Supervisor) -> Self {
        Self {
            recorder,
            supervisor,
            roots: Vec::new(),
            turn: None,
            interrupting: false,
            waiting: 0,
            plan: false,
            mode_error: None,
            model: None,
            session_id: None,
            cost: 0.0,
            api_error: None,
            open: None,
            tools: HashMap::new(),
            tasks: Vec::new(),
        }
    }

    /// Adds the workspace path a new process runs in to the roots that
    /// paths are made relative to.
    pub fn root(&mut self, workspace: &str) {
        let root = workspace.trim_end_matches('/').to_owned();
        if !root.is_empty() && !self.roots.contains(&root) {
            self.roots.push(root);
        }
    }

    /// The session id the binary reported last, which the next process
    /// resumes.
    pub fn session_id(&self) -> Option<String> {
        self.session_id.clone()
    }

    /// The model the last `init` line named.
    pub fn model(&self) -> Option<String> {
        self.model.clone()
    }

    /// Starts `turn`, which the adapter has recorded, for a new process or
    /// the one that runs, in Plan only when `plan` holds. A new process
    /// counts its cost from zero.
    pub fn start(&mut self, turn: Turn, fresh: bool, plan: bool) {
        if fresh {
            self.cost = 0.0;
        }
        self.turn = Some(turn);
        self.plan = plan;
        self.mode_error = None;
        self.interrupting = false;
        self.api_error = None;
        self.open = None;
        self.tools.clear();
    }

    /// Stops a Plan only turn whose `init` line reports the permission mode
    /// `mode` rather than `plan`, so the turn never runs in another mode.
    /// The interrupt ends the process, and the turn fails with the reason.
    fn check_mode(&mut self, mode: Option<&str>) {
        if !self.plan || self.turn.is_none() || mode == Some("plan") || self.mode_error.is_some() {
            return;
        }
        self.mode_error = Some(format!(
            "`claude` reported the permission mode `{}` in Plan only, so the daemon stopped the turn",
            mode.unwrap_or("none")
        ));
        eprintln!(
            "Stopping the Plan only turn of task {}, whose permission mode is `{}`.",
            self.recorder.task(),
            mode.unwrap_or("none")
        );
        if let Err(error) = self.supervisor.interrupt(self.recorder.task()) {
            eprintln!(
                "Cannot stop the turn of task {}: {error}.",
                self.recorder.task()
            );
        }
    }

    fn turn_id(&self) -> Option<TurnId> {
        self.turn.as_ref().map(|turn| turn.id.clone())
    }

    /// Maps one line of standard output.
    pub fn line(&mut self, line: &Value) -> Step {
        if let Some(id) = line.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(id.to_owned());
        }
        match line.get("type").and_then(Value::as_str) {
            Some("system") => {
                if line.get("subtype").and_then(Value::as_str) == Some("init") {
                    if let Some(model) = line.get("model").and_then(Value::as_str) {
                        self.model = Some(model.to_owned());
                    }
                    self.check_mode(line.get("permissionMode").and_then(Value::as_str));
                    if let Some(cwd) = line.get("cwd").and_then(Value::as_str) {
                        let cwd = cwd.trim_end_matches('/').to_owned();
                        if !self.roots.contains(&cwd) {
                            self.roots.push(cwd);
                        }
                    }
                }
                Step::Continue
            }
            Some("stream_event") => {
                if let Some(event) = line.get("event") {
                    self.stream_event(event);
                }
                Step::Continue
            }
            Some("assistant") => {
                self.assistant(line);
                Step::Continue
            }
            Some("user") => {
                if line.get("isReplay") != Some(&Value::Bool(true)) {
                    self.tool_results(line);
                }
                Step::Continue
            }
            Some("result") => self.result(line),
            _ => Step::Continue,
        }
    }

    fn stream_event(&mut self, event: &Value) {
        let Some(turn) = self.turn_id() else {
            return;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => self.open = None,
            Some("content_block_start") => {
                let block = event.get("content_block");
                let content = match block.and_then(|block| block.get("type")?.as_str()) {
                    Some("text") => ItemContent::AgentMessage {
                        text: String::new(),
                    },
                    Some("thinking") => ItemContent::Thinking {
                        text: String::new(),
                    },
                    _ => {
                        self.open = None;
                        return;
                    }
                };
                let item = Item {
                    id: self.recorder.item_id(),
                    status: ItemStatus::InProgress,
                    content,
                };
                self.recorder.item_started(&turn, &item);
                self.open = Some(item);
            }
            Some("content_block_delta") => {
                let delta = event.get("delta");
                let text = delta.and_then(|delta| match delta.get("type")?.as_str()? {
                    "text_delta" => delta.get("text")?.as_str(),
                    "thinking_delta" => delta.get("thinking")?.as_str(),
                    _ => None,
                });
                if let (Some(text), Some(open)) = (text, self.open.as_mut()) {
                    if let ItemContent::AgentMessage { text: grown }
                    | ItemContent::Thinking { text: grown } = &mut open.content
                    {
                        grown.push_str(text);
                    }
                    self.recorder.item_delta(&turn, &open.id, text);
                }
            }
            _ => {}
        }
    }

    fn assistant(&mut self, line: &Value) {
        let Some(turn) = self.turn_id() else {
            return;
        };
        let message = line.get("message");
        let blocks = message
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array);
        if line.get("is_api_error_message") == Some(&Value::Bool(true)) {
            let text = blocks
                .into_iter()
                .flatten()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            self.api_error = Some(text);
            return;
        }
        for block in blocks.into_iter().flatten() {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = str_of(block, "text");
                    self.finish_open(&turn, ItemContent::AgentMessage { text });
                }
                Some("thinking") => {
                    let text = str_of(block, "thinking");
                    self.finish_open(&turn, ItemContent::Thinking { text });
                }
                Some("tool_use") => {
                    self.open = None;
                    let id = str_of(block, "id");
                    let name = str_of(block, "name");
                    let input = block.get("input").cloned().unwrap_or(Value::Null);
                    self.tool_use(&turn, id, name, input);
                }
                _ => {}
            }
        }
    }

    /// Completes the streamed block with its full content, or records the
    /// content as a new item when nothing streamed.
    fn finish_open(&mut self, turn: &TurnId, content: ItemContent) {
        let same_kind = |open: &Item| {
            matches!(
                (&open.content, &content),
                (
                    ItemContent::AgentMessage { .. },
                    ItemContent::AgentMessage { .. }
                ) | (ItemContent::Thinking { .. }, ItemContent::Thinking { .. })
            )
        };
        match self.open.take() {
            Some(open) if same_kind(&open) => {
                let item = Item {
                    status: ItemStatus::Completed,
                    content,
                    ..open
                };
                self.recorder.item_updated(turn, &item);
            }
            _ => {
                let item = Item {
                    id: self.recorder.item_id(),
                    status: ItemStatus::Completed,
                    content,
                };
                self.recorder.item_started(turn, &item);
            }
        }
    }

    /// The item id of the tool use `tool_use_id`, which the stream and the
    /// permission prompt can each see first.
    pub fn tool_item(&mut self, tool_use_id: &str, name: &str, input: &Value) -> ItemId {
        let recorder = &self.recorder;
        self.tools
            .entry(tool_use_id.to_owned())
            .or_insert_with(|| Tool {
                id: recorder.item_id(),
                name: name.to_owned(),
                input: input.clone(),
                status: None,
                item: None,
            })
            .id
            .clone()
    }

    fn tool_use(&mut self, turn: &TurnId, id: String, name: String, input: Value) {
        let item_id = self.tool_item(&id, &name, &input);
        let content = match name.as_str() {
            "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
                Some(ItemContent::Diff(self.proposed(&name, &input)))
            }
            "TodoWrite" => Some(ItemContent::TodoList(TodoList {
                entries: todos(&input),
                explanation: None,
            })),
            "AskUserQuestion" | "TaskCreate" | "TaskUpdate" => None,
            _ => Some(ItemContent::ToolCall(ToolCall {
                kind: kind(&name),
                title: self.title(&name, &input),
                name: name.clone(),
                input: input.clone(),
                output: None,
                exit_code: None,
            })),
        };
        let Some(content) = content else {
            return;
        };
        let status = self
            .tools
            .get(&id)
            .and_then(|tool| tool.status)
            .unwrap_or(ItemStatus::InProgress);
        let item = Item {
            id: item_id,
            status,
            content,
        };
        self.recorder.item_started(turn, &item);
        if let Some(tool) = self.tools.get_mut(&id) {
            tool.item = Some(item);
        }
    }

    /// Moves the item of a tool use to `status`, as an approval does.
    pub fn tool_status(&mut self, tool_use_id: &str, status: ItemStatus) {
        let Some(turn) = self.turn_id() else {
            return;
        };
        let Some(tool) = self.tools.get_mut(tool_use_id) else {
            return;
        };
        tool.status = Some(status);
        if let Some(item) = tool.item.as_mut()
            && item.status != status
        {
            item.status = status;
            self.recorder.item_updated(&turn, item);
        }
    }

    fn tool_results(&mut self, line: &Value) {
        let Some(turn) = self.turn_id() else {
            return;
        };
        let blocks = line
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"));
        let detail = line.get("tool_use_result").unwrap_or(&Value::Null);
        for block in blocks {
            let id = str_of(block, "tool_use_id");
            let failed = block.get("is_error") == Some(&Value::Bool(true));
            let text = result_text(block.get("content"));
            let Some(tool) = self.tools.remove(&id) else {
                continue;
            };
            let status = if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            };
            match tool.name.as_str() {
                "TaskCreate" | "TaskUpdate" => {
                    if !failed {
                        self.task_change(&tool, detail);
                    }
                    let item = Item {
                        id: tool.id,
                        status,
                        content: ItemContent::TodoList(TodoList {
                            entries: self.tasks.iter().map(|(_, entry)| entry.clone()).collect(),
                            explanation: None,
                        }),
                    };
                    self.recorder.item_started(&turn, &item);
                }
                "AskUserQuestion" => {}
                _ => {
                    let Some(mut item) = tool.item else {
                        continue;
                    };
                    item.status = status;
                    match &mut item.content {
                        ItemContent::Diff(diff) => {
                            if failed {
                                diff.output = Some(text);
                            } else if let Some(change) = self.applied(&tool.input, detail) {
                                diff.changes = vec![change];
                            }
                        }
                        ItemContent::ToolCall(call) => {
                            if tool.name == "Bash" {
                                call.exit_code = if failed { exit_code(&text) } else { Some(0) };
                            }
                            call.output = Some(text);
                        }
                        _ => {}
                    }
                    self.recorder.item_updated(&turn, &item);
                }
            }
        }
    }

    fn task_change(&mut self, tool: &Tool, detail: &Value) {
        let input = &tool.input;
        if tool.name == "TaskCreate" {
            let id = detail
                .pointer("/task/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| (self.tasks.len() + 1).to_string());
            let entry = TodoEntry {
                text: str_of(input, "subject"),
                status: TodoStatus::Pending,
                active_text: input
                    .get("activeForm")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                phase: None,
            };
            self.tasks.push((id, entry));
            return;
        }
        let id = str_of(input, "taskId");
        if input.get("status").and_then(Value::as_str) == Some("deleted") {
            self.tasks.retain(|(task, _)| *task != id);
            return;
        }
        if let Some((_, entry)) = self.tasks.iter_mut().find(|(task, _)| *task == id) {
            if let Some(status) = input.get("status").and_then(todo_status) {
                entry.status = status;
            }
            if let Some(subject) = input.get("subject").and_then(Value::as_str) {
                entry.text = subject.to_owned();
            }
            if let Some(active) = input.get("activeForm").and_then(Value::as_str) {
                entry.active_text = Some(active.to_owned());
            }
        }
    }

    fn result(&mut self, line: &Value) -> Step {
        let Some(mut turn) = self.turn.take() else {
            return Step::Continue;
        };
        let errored = line.get("is_error") == Some(&Value::Bool(true));
        let aborted = line
            .get("terminal_reason")
            .and_then(Value::as_str)
            .is_some_and(|reason| reason.starts_with("aborted"));
        turn.status = if self.mode_error.is_some() {
            TurnStatus::Failed
        } else if self.interrupting || aborted {
            TurnStatus::Interrupted
        } else if errored {
            TurnStatus::Failed
        } else {
            TurnStatus::Completed
        };
        if let Some(error) = self.mode_error.take() {
            turn.error = Some(error);
        } else if turn.status == TurnStatus::Failed {
            let errors = line
                .get("errors")
                .and_then(Value::as_array)
                .map(|errors| {
                    errors
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|errors| !errors.is_empty());
            turn.error = self
                .api_error
                .take()
                .or_else(|| {
                    line.get("result")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .or(errors)
                .or_else(|| Some("the turn failed".to_owned()));
        }
        turn.model = self.model.clone().or(turn.model);
        turn.usage = self.usage(line);
        // The task waits for the user's review until the next turn.
        self.end(turn, true);
        Step::Ended
    }

    fn usage(&mut self, line: &Value) -> Option<Usage> {
        let usage = line.get("usage")?;
        let count = |name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
        let cached = count("cache_read_input_tokens");
        let cost = line
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .map(|total| {
                let turn = (total - self.cost).max(0.0);
                self.cost = total;
                turn
            });
        let context_window = self.model.as_deref().and_then(|model| {
            line.get("modelUsage")?
                .get(model)?
                .get("contextWindow")?
                .as_u64()
        });
        Some(Usage {
            input_tokens: count("input_tokens") + cached + count("cache_creation_input_tokens"),
            cached_input_tokens: cached,
            output_tokens: count("output_tokens"),
            context_tokens: None,
            context_window,
            cost_usd: cost,
        })
    }

    /// Ends the running turn because the process exited, with `error` when
    /// it was not interrupted.
    pub fn exited(&mut self, error: String) -> Step {
        let Some(mut turn) = self.turn.take() else {
            return Step::Continue;
        };
        if let Some(error) = self.mode_error.take() {
            turn.status = TurnStatus::Failed;
            turn.error = Some(error);
        } else if self.interrupting {
            turn.status = TurnStatus::Interrupted;
        } else {
            turn.status = TurnStatus::Failed;
            turn.error = Some(error);
        }
        turn.model = self.model.clone().or(turn.model);
        // The supervisor reports the exit itself.
        self.end(turn, false);
        Step::Ended
    }

    /// Records the end of `turn`. A block that still streams is complete
    /// as far as it got, and a tool use without a result has failed.
    fn end(&mut self, turn: Turn, review: bool) {
        if let Some(mut open) = self.open.take() {
            open.status = ItemStatus::Completed;
            self.recorder.item_updated(&turn.id, &open);
        }
        for tool in std::mem::take(&mut self.tools).into_values() {
            if let Some(mut item) = tool.item {
                item.status = ItemStatus::Failed;
                self.recorder.item_updated(&turn.id, &item);
            }
        }
        self.interrupting = false;
        self.api_error = None;
        if review {
            self.supervisor
                .report(self.recorder.task(), TaskState::Review);
        }
        self.recorder.turn_completed(&turn);
    }

    /// The path of `path` relative to the workspace root.
    fn relative(&self, path: &str) -> String {
        self.roots
            .iter()
            .find_map(|root| path.strip_prefix(root.as_str())?.strip_prefix('/'))
            .unwrap_or(path)
            .to_owned()
    }

    /// What a tool call acts on, which approval rules match against. A file
    /// tool names its file when the file lies in the workspace, `Bash` is
    /// named by its command line alone, and any other call by its input.
    pub fn rule_call(&self, name: &str, input: &Value) -> RuleCall {
        let member = |key: &str| input.get(key).and_then(Value::as_str);
        let file = match name {
            "Read" | "Write" | "Edit" | "MultiEdit" => member("file_path"),
            "NotebookEdit" => member("notebook_path"),
            _ => None,
        };
        let paths = file
            .and_then(|path| {
                self.roots
                    .iter()
                    .find_map(|root| path.strip_prefix(root.as_str())?.strip_prefix('/'))
            })
            .filter(|path| is_relative_path(path))
            .map(str::to_owned)
            .into_iter()
            .collect();
        let input = match (name, member("command")) {
            ("Bash", Some(command)) => json!({"command": command}),
            _ => input.clone(),
        };
        RuleCall {
            tool: name.to_owned(),
            input,
            paths,
        }
    }

    /// The one-line target of a tool call.
    pub fn title(&self, name: &str, input: &Value) -> String {
        let member = |key: &str| input.get(key).and_then(Value::as_str);
        let title = match name {
            "Bash" => member("command").map(str::to_owned),
            "Read" | "Write" | "Edit" | "MultiEdit" => {
                member("file_path").map(|p| self.relative(p))
            }
            "NotebookEdit" => member("notebook_path").map(|p| self.relative(p)),
            "Glob" | "Grep" => member("pattern").map(str::to_owned),
            "WebFetch" => member("url").map(str::to_owned),
            "WebSearch" => member("query").map(str::to_owned),
            "Task" | "Agent" => member("description").map(str::to_owned),
            _ => None,
        };
        title.unwrap_or_else(|| name.to_owned())
    }

    /// The change an edit tool asks to make, before it runs. An `Edit`
    /// finds its line numbers in the file as it is.
    fn proposed(&self, name: &str, input: &Value) -> Diff {
        let path = input
            .get("file_path")
            .or_else(|| input.get("notebook_path"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let current = std::fs::read_to_string(path).ok();
        let (change, diff) = match name {
            "Write" => {
                let new = str_of(input, "content");
                match &current {
                    None => (FileChangeKind::Add, hunk(1, "", 1, &new)),
                    Some(old) => (FileChangeKind::Update, hunk(1, old, 1, &new)),
                }
            }
            "Edit" => (FileChangeKind::Update, edit_hunk(current.as_deref(), input)),
            "MultiEdit" => (
                FileChangeKind::Update,
                input
                    .get("edits")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|edit| edit_hunk(current.as_deref(), edit))
                    .collect(),
            ),
            _ => (FileChangeKind::Update, String::new()),
        };
        Diff {
            changes: vec![FileChange {
                path: self.relative(path),
                change,
                new_path: None,
                diff,
            }],
            output: None,
        }
    }

    /// The change an edit tool made, from the `structuredPatch` of its
    /// result, or from the content of a file it created.
    fn applied(&self, input: &Value, detail: &Value) -> Option<FileChange> {
        let path = detail
            .get("filePath")
            .and_then(Value::as_str)
            .or_else(|| input.get("file_path").and_then(Value::as_str))?;
        let created = detail.get("type").and_then(Value::as_str) == Some("create");
        let diff = if created {
            hunk(1, "", 1, detail.get("content").and_then(Value::as_str)?)
        } else {
            let hunks = detail.get("structuredPatch")?.as_array()?;
            let mut diff = String::new();
            for patch in hunks {
                let number = |key: &str| patch.get(key).and_then(Value::as_u64).unwrap_or(0);
                diff.push_str(&format!(
                    "@@ -{},{} +{},{} @@\n",
                    number("oldStart"),
                    number("oldLines"),
                    number("newStart"),
                    number("newLines")
                ));
                for line in patch.get("lines")?.as_array()? {
                    diff.push_str(line.as_str()?);
                    diff.push('\n');
                }
            }
            diff
        };
        Some(FileChange {
            path: self.relative(path),
            change: if created {
                FileChangeKind::Add
            } else {
                FileChangeKind::Update
            },
            new_path: None,
            diff,
        })
    }
}

fn str_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The text of a `tool_result` block, which is a string or a list of
/// blocks.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The status a failed `Bash` result starts with, as `Exit code 2`.
fn exit_code(text: &str) -> Option<i64> {
    let rest = text.strip_prefix("Exit code ")?;
    rest.split(|c: char| !c.is_ascii_digit() && c != '-')
        .next()?
        .parse()
        .ok()
}

fn kind(name: &str) -> ToolKind {
    match name {
        "Bash" => ToolKind::Execute,
        "Read" => ToolKind::Read,
        "Glob" | "Grep" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Fetch,
        "Task" | "Agent" | "TaskGet" | "TaskList" => ToolKind::Think,
        _ => ToolKind::Other,
    }
}

fn todo_status(status: &Value) -> Option<TodoStatus> {
    match status.as_str()? {
        "pending" => Some(TodoStatus::Pending),
        "in_progress" => Some(TodoStatus::InProgress),
        "completed" => Some(TodoStatus::Completed),
        _ => None,
    }
}

/// The entries of a `TodoWrite` call.
fn todos(input: &Value) -> Vec<TodoEntry> {
    input
        .get("todos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|todo| TodoEntry {
            text: str_of(todo, "content"),
            status: todo
                .get("status")
                .and_then(todo_status)
                .unwrap_or(TodoStatus::Pending),
            active_text: todo
                .get("activeForm")
                .and_then(Value::as_str)
                .map(str::to_owned),
            phase: None,
        })
        .collect()
}

/// One hunk that replaces `old` at line `old_start` with `new` at line
/// `new_start`.
fn hunk(old_start: usize, old: &str, new_start: usize, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let start = |start: usize, lines: usize| if lines == 0 { start - 1 } else { start };
    let mut diff = format!(
        "@@ -{},{} +{},{} @@\n",
        start(old_start, old.len()),
        old.len(),
        start(new_start, new.len()),
        new.len()
    );
    for line in old {
        diff.push('-');
        diff.push_str(line);
        diff.push('\n');
    }
    for line in new {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

/// The hunk of one `Edit`, at the line where `old_string` starts in the
/// file, or at line 1 when the file does not hold it.
fn edit_hunk(current: Option<&str>, edit: &Value) -> String {
    let old = str_of(edit, "old_string");
    let new = str_of(edit, "new_string");
    let line = current
        .and_then(|text| {
            text.find(&old)
                .map(|at| text[..at].matches('\n').count() + 1)
        })
        .unwrap_or(1);
    hunk(line, &old, line, &new)
}

/// The tool use input of `AskUserQuestion` with the user's answers, keyed
/// by question text as the binary reads them.
pub fn answered(input: &Value, answers: serde_json::Map<String, Value>) -> Value {
    let mut input = input.clone();
    if let Some(members) = input.as_object_mut() {
        members.insert("answers".to_owned(), Value::Object(answers));
        input
    } else {
        json!({"answers": answers})
    }
}
