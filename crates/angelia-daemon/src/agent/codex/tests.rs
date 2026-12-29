//! The Codex adapter against `angelia-fake-agent`, which a link named
//! `codex` in the agent directory runs under ADR 0040, replaying the Codex
//! fixtures of `crates/angelia-fake-agent/transcripts/codex/`. Each test
//! drives the adapter through the session layer, reads what it sends to
//! the clients, and answers its requests as a client does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use angelia_protocol::agent::AgentStop;
use angelia_protocol::approval::ApprovalScope;
use angelia_protocol::environment::EnvironmentSource;
use angelia_protocol::method::TurnStartParams;
use angelia_protocol::repository::Vcs;
use angelia_protocol::session::Thread;
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{Id, Response};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::*;
use crate::agent::claude;
use crate::enroll;
use crate::environment::ResolvedEnvironment;
use crate::repository::tests::TempDir;
use crate::session::Sessions;

/// How long a test waits for the fake agent. The first start of a new
/// binary can be slow on a host that checks it first.
const PATIENCE: Duration = Duration::from_secs(60);

/// The fake agent, which cargo builds beside the daemon's tests.
fn fake_agent() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().and_then(Path::parent).unwrap();
    let path = profile.join("angelia-fake-agent");
    assert!(
        path.exists(),
        "{} is missing, so build it with `cargo build -p angelia-fake-agent`",
        path.display()
    );
    path
}

/// A Codex fixture of the fake agent.
fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../angelia-fake-agent/transcripts/codex")
        .join(format!("{name}.toml"));
    path.to_str().unwrap().to_owned()
}

/// A message the daemon sent to the clients of the task's thread.
enum Event {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        method: String,
        params: Value,
        id: String,
    },
}

/// The answer to one request, which a test gives as a client would.
struct Reply {
    sessions: Arc<Sessions>,
    id: String,
}

impl Reply {
    fn send(self, answer: Result<Value, ErrorObject>) -> Result<(), ()> {
        let id = Id::from(self.id.as_str());
        self.sessions.respond(match answer {
            Ok(result) => Response::result(id, result),
            Err(error) => Response::error(Some(id), error),
        });
        Ok(())
    }
}

/// A daemon with an enrollment, a `codex` link to the fake agent, the
/// workspace of task `ta-1` and its sessions.
struct Setup {
    temp: TempDir,
    workspace: Workspace,
    supervisor: Supervisor,
    sessions: Arc<Sessions>,
    notices: broadcast::Receiver<String>,
    /// The states reported to the coordinator, in order.
    reported: Vec<String>,
    /// The rule the next `rule/match` finds.
    rule: Option<Value>,
    /// The params of each `rule/match`, in order.
    matched: Vec<Value>,
    /// The params of each `approval/report`, in order.
    approvals: Vec<Value>,
}

impl Setup {
    fn new() -> Self {
        let temp = TempDir::new();
        let state = temp.dir("state");
        let enrollment =
            json!({"coordinator": "http://127.0.0.1:1/", "daemon_id": "d-1", "tenant": "default"});
        std::fs::write(state.join(enroll::ENROLLMENT_FILE), enrollment.to_string()).unwrap();
        let agents = temp.dir("agents");
        std::os::unix::fs::symlink(fake_agent(), agents.join("codex")).unwrap();
        let workspace = Workspace {
            task: "ta-1".into(),
            repository: "re-1".into(),
            vcs: Vcs::Git,
            path: temp.dir("workspace").to_str().unwrap().to_owned(),
            base: "0".repeat(40),
        };
        let (sender, notices) = broadcast::channel(1024);
        let supervisor = Supervisor::new(Some(agents), &state, sender.clone())
            .with_grace(Duration::from_millis(300));
        let claude = claude::Options {
            relay: None,
            sockets: temp.dir("sockets"),
            prompt_timeout: claude::PROMPT_TIMEOUT,
        };
        let sessions = Arc::new(Sessions::new(supervisor.clone(), claude, sender));
        Self {
            temp,
            workspace,
            supervisor,
            sessions,
            notices,
            reported: Vec::new(),
            rule: None,
            matched: Vec::new(),
            approvals: Vec::new(),
        }
    }

    /// The context of a turn whose agent replays `transcript`.
    fn context(&self, transcript: &str) -> TurnContext {
        TurnContext {
            workspace: self.workspace.clone(),
            environment: ResolvedEnvironment {
                source: EnvironmentSource::Flake,
                set: BTreeMap::from([(
                    "ANGELIA_FAKE_AGENT_TRANSCRIPT".to_owned(),
                    transcript.to_owned(),
                )]),
                unset: BTreeSet::new(),
            },
        }
    }

    /// Writes a transcript of the Codex protocol and returns its path.
    fn transcript(&self, name: &str, steps: &str) -> String {
        let path = self.temp.0.join(format!("{name}.toml"));
        std::fs::write(&path, format!("format = 1\nprotocol = \"codex\"\n{steps}")).unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// Sends `turn/start` with `text` as a client would, naming `codex`.
    async fn start(&self, transcript: &str, text: &str) -> Result<TurnId, ErrorObject> {
        self.start_with(transcript, text, Choice::default()).await
    }

    /// Sends `turn/start` with `text` and the model, effort and mode of
    /// `choice`, naming `codex`.
    async fn start_with(
        &self,
        transcript: &str,
        text: &str,
        choice: Choice,
    ) -> Result<TurnId, ErrorObject> {
        let params = TurnStartParams {
            text: text.to_owned(),
            agent: Some("codex".to_owned()),
            model: choice.model,
            thinking: choice.thinking,
            mode: choice.mode,
        };
        let tenant = "default".into();
        let started = self.sessions.turn(
            &tenant,
            &self.workspace.task,
            params,
            self.context(transcript),
        );
        tokio::time::timeout(PATIENCE, started)
            .await
            .expect("the turn starts in time")
            .map(|result| result.turn)
    }

    async fn turn(&self, transcript: &str, text: &str) -> TurnId {
        self.start(transcript, text).await.expect("the turn starts")
    }

    async fn interrupt(&self, turn: &TurnId) -> Result<(), ErrorObject> {
        let interrupt = self.sessions.interrupt(&self.workspace.task, turn);
        tokio::time::timeout(PATIENCE, interrupt)
            .await
            .expect("the interrupt in time")
    }

    /// The thread as `thread/read` returns it.
    fn thread(&self) -> Thread {
        self.sessions.read(&self.workspace.task)
    }

    /// Reads one message the daemon sent, keeping a task report aside.
    fn decode(&mut self, text: &str) -> Option<Event> {
        let envelope: Value = serde_json::from_str(text).unwrap();
        let payload = &envelope["payload"];
        let method = payload["method"].as_str().unwrap_or_default().to_owned();
        if method == "task/report" {
            let state = payload["params"]["state"].as_str().unwrap().to_owned();
            self.reported.push(state);
            return None;
        }
        if method == "agent/status" {
            return None;
        }
        // The coordinator's part under ADR 0081, which finds no rule unless
        // the test set one.
        if method == "rule/match" {
            let id = Id::from(payload["id"].as_str().unwrap());
            let rule = self.rule.take().unwrap_or(Value::Null);
            self.matched.push(payload["params"].clone());
            self.sessions
                .respond(Response::result(id, json!({"rule": rule})));
            return None;
        }
        if method == "approval/report" {
            self.approvals.push(payload["params"].clone());
            return None;
        }
        assert_eq!(envelope["routing"]["thread"], "ta-1", "{envelope}");
        let params = payload["params"].clone();
        Some(match payload["id"].as_str() {
            Some(id) => Event::Request {
                method,
                params,
                id: id.to_owned(),
            },
            None => Event::Notification { method, params },
        })
    }

    /// The next message for the clients of the thread.
    async fn event(&mut self) -> Event {
        loop {
            let text = tokio::time::timeout(PATIENCE, self.notices.recv())
                .await
                .expect("an event in time")
                .expect("the notices are open");
            if let Some(event) = self.decode(&text) {
                return event;
            }
        }
    }

    /// Reads notifications until the next request, and returns its method,
    /// params and reply.
    async fn request(&mut self) -> (String, Value, Reply) {
        loop {
            if let Event::Request { method, params, id } = self.event().await {
                let reply = Reply {
                    sessions: Arc::clone(&self.sessions),
                    id,
                };
                return (method, params, reply);
            }
        }
    }

    /// Reads events until `turn/completed`, and returns the thread.
    async fn completed(&mut self) -> Thread {
        loop {
            match self.event().await {
                Event::Notification { method, .. } if method == "turn/completed" => {
                    return self.thread();
                }
                Event::Request { method, .. } => panic!("an unexpected {method}"),
                Event::Notification { .. } => {}
            }
        }
    }

    /// The messages sent so far without waiting.
    fn drain(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(text) = self.notices.try_recv() {
            events.extend(self.decode(&text));
        }
        events
    }

    /// The states reported to the coordinator so far.
    fn reports(&mut self) -> Vec<String> {
        self.drain();
        self.reported.clone()
    }

    /// How many requests still wait for an answer, which the daemon sends
    /// again on a new connection.
    fn pending(&mut self) -> usize {
        self.drain();
        self.sessions.send_again();
        self.drain()
            .iter()
            .filter(|event| matches!(event, Event::Request { .. }))
            .count()
    }

    async fn stop(&self) {
        self.supervisor
            .stop(&self.workspace.task, AgentStop::Archive)
            .await;
    }
}

/// The items of the only turn of `thread`, as JSON.
fn items(thread: &Thread) -> Vec<Value> {
    assert_eq!(thread.turns.len(), 1, "{thread:?}");
    thread.turns[0]
        .items
        .iter()
        .map(|item| serde_json::to_value(item).unwrap())
        .collect()
}

fn of_type<'a>(items: &'a [Value], kind: &str) -> Vec<&'a Value> {
    items
        .iter()
        .filter(|item| item["content"]["type"] == kind)
        .collect()
}

fn once(option: &str) -> Result<Value, ErrorObject> {
    Ok(json!({"option": option, "scope": {"type": "once"}}))
}

#[tokio::test]
async fn a_turn_maps_messages_reasoning_and_usage() {
    let mut setup = Setup::new();
    let turn = setup
        .turn(&fixture("agent-message"), "What does this repository do?")
        .await;
    let thread = setup.completed().await;
    let done = &thread.turns[0];
    assert_eq!(done.id, turn);
    assert_eq!(done.status, TurnStatus::Completed);
    assert_eq!(done.model.as_deref(), Some("gpt-5.5-codex"));
    let usage = done.usage.as_ref().expect("usage");
    assert_eq!(usage.context_window, Some(272_000));
    assert!(
        usage.input_tokens > 0 && usage.output_tokens > 0,
        "{usage:?}"
    );

    let items = items(&thread);
    assert_eq!(
        of_type(&items, "user_message")[0]["content"]["text"],
        "What does this repository do?"
    );
    let thinking = of_type(&items, "thinking");
    assert_eq!(
        thinking[0]["content"]["text"],
        "Reading the README\n\nSummarizing the purpose"
    );
    let message = of_type(&items, "agent_message");
    assert_eq!(message[0]["status"], "completed");
    assert!(
        !message[0]["content"]["text"].as_str().unwrap().is_empty(),
        "{items:?}"
    );
    assert_eq!(setup.reports(), ["running", "review"]);
    setup.stop().await;
}

#[tokio::test]
async fn a_command_approval_reaches_the_client_and_its_answer_runs_the_command() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("command-approval"),
            "List the files in the workspace.",
        )
        .await;
    let (method, params, reply) = setup.request().await;
    assert_eq!(method, "approval/request");
    let prompt = &params["prompt"];
    assert_eq!(prompt["tool"], "commandExecution");
    assert_eq!(prompt["title"], "ls");
    assert_eq!(prompt["reason"], "List the workspace");
    let ls = json!({"type": "call", "tool": "commandExecution", "input": {"command": "ls"}});
    assert_eq!(
        prompt["scopes"],
        json!([
            {"type": "once"},
            {"type": "task", "target": ls},
            {"type": "repository", "target": ls},
        ])
    );
    assert_eq!(
        setup.matched,
        [
            json!({"task": "ta-1", "item": params["item"], "call": {"tool": "commandExecution", "input": {"command": "ls"}}})
        ]
    );
    let options: Vec<&str> = prompt["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["id"].as_str().unwrap())
        .collect();
    assert_eq!(options, ["accept", "acceptForSession", "decline", "cancel"]);

    // The call waits on the approval, and the approval is pending.
    let thread = setup.thread();
    let pending = items(&thread);
    let call = &of_type(&pending, "tool_call")[0];
    assert_eq!(call["status"], "pending");
    assert_eq!(prompt["call"], call["id"]);
    assert_eq!(of_type(&pending, "approval")[0]["status"], "pending");
    assert_eq!(params["item"], of_type(&pending, "approval")[0]["id"]);

    let reply_id = reply.id.clone();
    reply.send(once("accept")).unwrap();
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Completed);
    let items = items(&thread);
    let approval = &of_type(&items, "approval")[0];
    assert_eq!(approval["status"], "completed");
    assert_eq!(
        approval["content"]["decision"],
        json!({"option": "accept", "scope": {"type": "once"}})
    );
    let calls = of_type(&items, "tool_call");
    assert_eq!(calls.len(), 2, "{items:?}");
    assert_eq!(calls[0]["status"], "completed");
    assert_eq!(calls[0]["content"]["kind"], "search");
    assert_eq!(calls[0]["content"]["output"], "README.md\nsrc\n");
    assert_eq!(calls[0]["content"]["exit_code"], 0);
    assert_eq!(calls[1]["status"], "failed");
    assert_eq!(calls[1]["content"]["kind"], "read");
    assert_eq!(calls[1]["content"]["exit_code"], 1);
    assert_eq!(setup.reports(), ["running", "waiting", "running", "review"]);
    assert_eq!(
        setup.approvals,
        [json!({
            "task": "ta-1",
            "item": params["item"],
            "request": reply_id,
            "effect": "allow",
            "scope": {"type": "once"},
        })]
    );
    setup.stop().await;
}

#[tokio::test]
async fn a_rule_answers_a_command_without_asking() {
    let mut setup = Setup::new();
    let scope = json!({"type": "repository", "target": {"type": "call", "tool": "commandExecution", "input": {"command": "ls"}}});
    setup.rule = Some(json!({
        "id": "0190a8b4-0000-7000-8000-00000000r002",
        "scope": scope,
        "effect": "allow",
        "task": "ta-0",
        "daemon": "d-1",
        "repository": "re-1",
        "user": "0190a8b4-0000-7000-8000-000000000000",
        "created_at": 1_800_000_000_000_u64,
    }));
    setup
        .turn(
            &fixture("command-approval"),
            "List the files in the workspace.",
        )
        .await;
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Completed);
    let items = items(&thread);
    let approval = &of_type(&items, "approval")[0];
    assert_eq!(approval["status"], "completed");
    assert_eq!(
        approval["content"]["decision"],
        json!({"option": "accept", "scope": scope, "rule": "0190a8b4-0000-7000-8000-00000000r002"})
    );
    assert_eq!(of_type(&items, "tool_call")[0]["status"], "completed");
    assert_eq!(setup.matched.len(), 1);
    assert_eq!(setup.approvals, Vec::<Value>::new());
    setup.stop().await;
}

#[tokio::test]
async fn a_declined_or_cancelled_command_does_not_run() {
    for (option, status) in [
        ("decline", TurnStatus::Completed),
        ("cancel", TurnStatus::Interrupted),
    ] {
        let mut setup = Setup::new();
        setup
            .turn(
                &fixture("command-approval"),
                "List the files in the workspace.",
            )
            .await;
        let (_, _, reply) = setup.request().await;
        reply.send(once(option)).unwrap();
        let thread = setup.completed().await;
        assert_eq!(thread.turns[0].status, status, "{option}");
        let items = items(&thread);
        assert_eq!(of_type(&items, "tool_call")[0]["status"], "failed");
        assert_eq!(
            of_type(&items, "approval")[0]["content"]["decision"]["option"],
            option
        );
        setup.stop().await;
    }
}

#[tokio::test]
async fn an_answer_the_request_did_not_offer_declines() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("command-approval"),
            "List the files in the workspace.",
        )
        .await;
    let (_, _, reply) = setup.request().await;
    let unoffered = json!({"option": "accept", "scope": {"type": "task", "target": {"type": "call", "tool": "commandExecution", "input": null}}});
    reply.send(Ok(unoffered)).unwrap();
    let thread = setup.completed().await;
    let items = items(&thread);
    let approval = &of_type(&items, "approval")[0];
    assert_eq!(approval["status"], "failed");
    assert!(approval["content"].get("decision").is_none(), "{approval}");
    // The fixture's decline branch reports the command declined.
    assert_eq!(of_type(&items, "tool_call")[0]["status"], "failed");
    setup.stop().await;
}

#[tokio::test]
async fn an_interrupt_withdraws_an_open_approval() {
    let mut setup = Setup::new();
    let turn = setup
        .turn(
            &fixture("command-approval"),
            "List the files in the workspace.",
        )
        .await;
    let (_, _, reply) = setup.request().await;
    setup.interrupt(&turn).await.expect("the interrupt");
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Interrupted);
    let items = items(&thread);
    assert_eq!(of_type(&items, "approval")[0]["status"], "failed");
    // The request was withdrawn, so no reconnect sends it again.
    assert_eq!(setup.pending(), 0);
    drop(reply);
    assert_eq!(setup.reports(), ["running", "waiting", "running", "review"]);

    let again = setup.interrupt(&turn).await.unwrap_err();
    assert_eq!(again.code, error_code::INVALID_PARAMS);
    setup.stop().await;
}

#[tokio::test]
async fn an_interrupt_ends_a_streaming_turn() {
    let mut setup = Setup::new();
    let turn = setup
        .turn(&fixture("interrupted-turn"), "Write a long story.")
        .await;
    // Wait until the message streams before interrupting.
    loop {
        if let Event::Notification { method, params } = setup.event().await
            && method == "item/delta"
        {
            assert_eq!(params["turn"], json!(turn));
            assert_eq!(params["text"], "Once upon a time");
            break;
        }
    }
    setup.interrupt(&turn).await.unwrap();
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Interrupted);
    let items = items(&thread);
    assert_eq!(
        of_type(&items, "agent_message")[0]["content"]["text"],
        "Once upon a time"
    );
    setup.stop().await;
}

#[tokio::test]
async fn a_file_change_maps_to_a_diff_item_behind_an_approval() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("file-change"), "Add notes and retitle the README.")
        .await;
    let (method, params, reply) = setup.request().await;
    assert_eq!(method, "approval/request");
    assert_eq!(params["prompt"]["tool"], "fileChange");
    assert_eq!(params["prompt"]["title"], "notes.md, README.md");
    reply.send(once("acceptForSession")).unwrap();
    let thread = setup.completed().await;
    let items = items(&thread);
    let diff = &of_type(&items, "diff")[0];
    assert_eq!(diff["status"], "completed");
    assert_eq!(
        diff["content"]["changes"],
        json!([
            {"path": "notes.md", "change": "add", "diff": "@@ -0,0 +1,2 @@\n+# Notes\n+First entry.\n"},
            {"path": "README.md", "change": "update", "diff": "@@ -1 +1 @@\n-# Demo\n+# Demo service\n"},
        ])
    );
    assert_eq!(params["prompt"]["call"], diff["id"]);
    setup.stop().await;

    let mut setup = Setup::new();
    setup
        .turn(&fixture("file-change"), "Add notes and retitle the README.")
        .await;
    let (_, _, reply) = setup.request().await;
    reply.send(once("decline")).unwrap();
    let thread = setup.completed().await;
    let declined = self::items(&thread);
    assert_eq!(of_type(&declined, "diff")[0]["status"], "failed");
    setup.stop().await;
}

#[tokio::test]
async fn a_request_for_user_input_becomes_an_ask_form() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("user-input"), "Set up storage for the service.")
        .await;
    let (method, params, reply) = setup.request().await;
    assert_eq!(method, "ask/request");
    let questions = params["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0]["id"], "database");
    assert_eq!(questions[0]["header"], "Database");
    assert_eq!(questions[0]["choices"][0]["id"], "SQLite");
    assert_eq!(questions[0]["free_text"], false);
    assert_eq!(questions[1]["free_text"], true);
    reply
        .send(Ok(json!({"answers": [
            {"question": "database", "choices": ["Postgres"]},
            {"question": "name", "text": "orders"},
        ]})))
        .unwrap();
    let thread = setup.completed().await;
    let items = items(&thread);
    assert_eq!(of_type(&items, "ask_form")[0]["status"], "completed");
    assert_eq!(
        of_type(&items, "agent_message")[0]["content"]["text"],
        "The service will use Postgres with a database named orders."
    );
    setup.stop().await;
}

#[tokio::test]
async fn a_plan_becomes_one_todo_list_item() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("plan-updates"), "Plan the release.")
        .await;
    let thread = setup.completed().await;
    let items = items(&thread);
    let lists = of_type(&items, "todo_list");
    assert_eq!(lists.len(), 1, "{items:?}");
    assert_eq!(
        lists[0]["content"],
        json!({
            "type": "todo_list",
            "entries": [
                {"text": "Update the changelog", "status": "completed"},
                {"text": "Tag the release", "status": "in_progress"},
            ],
            "explanation": "The changelog is done.",
        })
    );
    setup.stop().await;
}

#[tokio::test]
async fn a_failed_turn_carries_the_final_error() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("failed-turn"), "Summarize the open issues.")
        .await;
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Failed);
    assert_eq!(
        thread.turns[0].error.as_deref(),
        Some("You have reached your usage limit.")
    );
    setup.stop().await;
}

/// The handshake of a transcript, up to the result of `thread/start` or
/// `thread/resume` that `expect` matches, and the start of turn `tu-codex`.
fn handshake(expect: &str) -> String {
    format!(
        r#"
[vars]
thread_id = "th-codex"
turn_id = "tu-codex"

[[steps]]
expect = '{{"method": "initialize", "params": {{"clientInfo": {{"name": "angelia-daemon"}}}}}}'
capture = {{ init_id = "/id" }}

[[steps]]
emit = '{{"id": "${{init_id}}", "result": {{"codexHome": "${{codex_home}}", "platformFamily": "unix", "platformOs": "${{platform_os}}", "userAgent": "t"}}}}'

[[steps]]
expect = '{{"method": "initialized"}}'

[[steps]]
expect = '{expect}'
capture = {{ start_id = "/id" }}

[[steps]]
emit = '''
{{"id": "${{start_id}}", "result": {{
  "thread": {{"id": "${{thread_id}}", "sessionId": "s", "cwd": "${{cwd}}", "modelProvider": "openai", "preview": "", "ephemeral": false,
    "createdAt": 1, "updatedAt": 1, "status": {{"type": "idle"}}, "source": "appServer", "cliVersion": "0.179.0", "turns": [], "projectId": null}},
  "model": "gpt-5.5-codex", "modelProvider": "openai", "cwd": "${{cwd}}", "approvalPolicy": "on-request", "approvalsReviewer": "user",
  "sandbox": {{"type": "workspaceWrite"}}}}}}
'''

[[steps]]
expect = '{{"method": "turn/start", "params": {{"threadId": "${{thread_id}}"}}}}'
capture = {{ turn_req = "/id" }}

[[steps]]
emit = '''
{{"id": "${{turn_req}}", "result": {{"turn": {{"id": "${{turn_id}}", "status": "inProgress", "items": []}}}}}}
{{"method": "turn/started", "params": {{"threadId": "${{thread_id}}", "turn": {{"id": "${{turn_id}}", "status": "inProgress", "items": []}}}}}}
'''
"#
    )
}

#[tokio::test]
async fn later_turns_run_on_the_same_process_and_each_end_moves_the_task_to_review() {
    let mut setup = Setup::new();
    let completed = |turn: &str| {
        format!(
            "[[steps]]\nemit = '{{\"method\": \"turn/completed\", \"params\": {{\"threadId\": \"th-codex\", \"turn\": {{\"id\": \"{turn}\", \"status\": \"completed\", \"items\": []}}}}}}'\n"
        )
    };
    let second = r#"
[[steps]]
expect = '{"method": "turn/start", "params": {"threadId": "th-codex"}}'
text = "And then?"
capture = { second_req = "/id" }

[[steps]]
emit = '''
{"id": "${second_req}", "result": {"turn": {"id": "tu-codex-2", "status": "inProgress", "items": []}}}
{"method": "turn/started", "params": {"threadId": "th-codex", "turn": {"id": "tu-codex-2", "status": "inProgress", "items": []}}}
'''
"#;
    let steps = format!(
        "{}\n{}\n{second}\n{}",
        handshake(r#"{"method": "thread/start"}"#),
        completed("tu-codex"),
        completed("tu-codex-2"),
    );
    let transcript = setup.transcript("two-turns", &steps);
    let first = setup.turn(&transcript, "Hello.").await;
    setup.completed().await;
    let second = setup.turn(&transcript, "And then?").await;
    let thread = setup.completed().await;
    assert_ne!(first, second);
    assert_eq!(thread.turns.len(), 2);
    assert!(
        thread
            .turns
            .iter()
            .all(|turn| turn.status == TurnStatus::Completed)
    );
    assert_eq!(setup.reports(), ["running", "review", "running", "review"]);
    setup.stop().await;
}

#[tokio::test]
async fn the_daemon_asks_for_the_users_approvals_and_the_workspace_sandbox() {
    let mut setup = Setup::new();
    let start = r#"{"method": "thread/start", "params": {"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write", "cwd": "${cwd}"}}"#;
    let steps = format!(
        "{}\n[[steps]]\nemit = '{{\"method\": \"turn/completed\", \"params\": {{\"threadId\": \"th-codex\", \"turn\": {{\"id\": \"tu-codex\", \"status\": \"completed\", \"items\": []}}}}}}'\n",
        handshake(start)
    );
    let transcript = setup.transcript("policies", &steps);
    setup.turn(&transcript, "Hello.").await;
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Completed);
    setup.stop().await;
}

#[tokio::test]
async fn an_exit_fails_the_turn_and_the_next_turn_resumes_the_thread() {
    let mut setup = Setup::new();
    let start = r#"{"method": "thread/start"}"#;
    let crash = format!(
        "{}\n[[steps]]\nstderr = \"lost the connection\"\n\n[[steps]]\nexit = 1\n",
        handshake(start)
    );
    let crash = setup.transcript("crash", &crash);
    setup.turn(&crash, "Hello.").await;
    let thread = setup.completed().await;
    assert_eq!(thread.turns[0].status, TurnStatus::Failed);
    assert_eq!(
        thread.turns[0].error.as_deref(),
        Some("codex exited with status 1")
    );
    let interrupt = setup.interrupt(&thread.turns[0].id).await;
    assert_eq!(interrupt.unwrap_err().code, error_code::INVALID_PARAMS);

    let resume = r#"{"method": "thread/resume", "params": {"threadId": "th-codex", "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write"}}"#;
    let resumed = format!(
        "{}\n[[steps]]\nemit = '{{\"method\": \"turn/completed\", \"params\": {{\"threadId\": \"th-codex\", \"turn\": {{\"id\": \"tu-codex\", \"status\": \"completed\", \"items\": []}}}}}}'\n",
        handshake(resume)
    );
    let resumed = setup.transcript("resume", &resumed);
    let turn = setup.turn(&resumed, "Go on.").await;
    let thread = setup.completed().await;
    assert_eq!(thread.turns.len(), 2);
    assert_eq!(thread.turns[1].id, turn);
    assert_eq!(thread.turns[1].status, TurnStatus::Completed);
    // The supervisor reports the exit, and each new process its start.
    assert_eq!(setup.reports(), ["running", "review", "running", "review"]);
    setup.stop().await;
}

#[tokio::test]
async fn a_server_that_cannot_start_is_refused() {
    let setup = Setup::new();
    std::fs::remove_file(setup.temp.0.join("agents/codex")).unwrap();
    let error = setup
        .start(&fixture("agent-message"), "Hi.")
        .await
        .unwrap_err();
    assert_eq!(error.code, error_code::AGENT_REFUSED);
}

#[test]
fn policies_that_skip_the_user_are_refused() {
    use codex::{ApprovalsReviewer, AskForApproval, SandboxMode, SandboxPolicy};
    let ours = thread_start("/w");
    assert_eq!(
        refusal(
            ours.approval_policy.as_ref(),
            ours.approvals_reviewer,
            ours.sandbox,
            None
        ),
        None
    );
    let resume = thread_resume("/w", "th");
    assert_eq!(
        refusal(
            resume.approval_policy.as_ref(),
            resume.approvals_reviewer,
            resume.sandbox,
            None
        ),
        None
    );
    let granular = AskForApproval::Granular {
        mcp_elicitations: true,
        request_permissions: None,
        rules: true,
        sandbox_approval: false,
        skill_approval: None,
    };
    for refused in [
        refusal(Some(&AskForApproval::Never), None, None, None),
        refusal(Some(&granular), None, None, None),
        refusal(None, Some(ApprovalsReviewer::AutoReview), None, None),
        refusal(None, Some(ApprovalsReviewer::GuardianSubagent), None, None),
        refusal(None, None, Some(SandboxMode::DangerFullAccess), None),
        refusal(None, None, None, Some(&SandboxPolicy::DangerFullAccess)),
        refusal(
            None,
            None,
            None,
            Some(&SandboxPolicy::ExternalSandbox {
                network_access: None,
            }),
        ),
    ] {
        assert!(refused.is_some());
    }
    assert_eq!(
        refusal(
            Some(&AskForApproval::Untrusted),
            None,
            Some(SandboxMode::ReadOnly),
            Some(&SandboxPolicy::ReadOnly {
                network_access: None
            })
        ),
        None
    );
}

#[test]
fn paths_are_made_relative_to_the_workspace() {
    let roots = vec!["/srv/w".to_owned(), "/private/srv/w".to_owned()];
    assert_eq!(relative("/srv/w/src/lib.rs", &roots), "src/lib.rs");
    assert_eq!(relative("/private/srv/w/a.md", &roots), "a.md");
    assert_eq!(relative("/srv/wx/a.md", &roots), "/srv/wx/a.md");
    assert_eq!(relative("/etc/hosts", &roots), "/etc/hosts");
}

#[test]
fn an_amendment_option_names_its_prefix() {
    let params: codex::CommandExecutionRequestApprovalParams = serde_json::from_value(json!({
        "itemId": "c1", "threadId": "t", "turnId": "u", "startedAtMs": 1,
        "command": "cargo test -p x", "proposedExecpolicyAmendment": ["cargo", "test"],
    }))
    .unwrap();
    let prompt = command_prompt(&params, None, &command_call(&params));
    let ids: Vec<&str> = prompt.options.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "accept",
            "acceptForSession",
            "acceptWithExecpolicyAmendment",
            "decline",
            "cancel"
        ]
    );
    let item = Item {
        id: "it-1".into(),
        status: ItemStatus::Completed,
        content: ItemContent::Approval(Approval {
            prompt,
            decision: Some(ApprovalDecision {
                option: "acceptWithExecpolicyAmendment".into(),
                scope: ApprovalScope::Once,
                rule: None,
            }),
        }),
    };
    assert_eq!(
        serde_json::to_value(command_decision(&item, &params)).unwrap(),
        json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["cargo", "test"]}})
    );
}

#[tokio::test]
async fn a_server_that_refuses_the_thread_is_stopped() {
    let mut setup = Setup::new();
    let steps = r#"
[[steps]]
expect = '{"method": "initialize"}'
capture = { init_id = "/id" }

[[steps]]
emit = '{"id": "${init_id}", "result": {"codexHome": "${codex_home}", "platformFamily": "unix", "platformOs": "${platform_os}", "userAgent": "t"}}'

[[steps]]
expect = '{"method": "initialized"}'

[[steps]]
expect = '{"method": "thread/start"}'
capture = { start_id = "/id" }

[[steps]]
emit = '{"id": "${start_id}", "error": {"code": -32600, "message": "not signed in"}}'
"#;
    let transcript = setup.transcript("refused-thread", steps);
    let error = setup.start(&transcript, "Hello.").await.unwrap_err();
    assert_eq!(error.code, error_code::INTERNAL_ERROR);
    assert!(error.message.contains("not signed in"), "{}", error.message);
    assert!(!setup.supervisor.is_running(&setup.workspace.task));
    assert_eq!(setup.reports(), ["running", "review"]);
}

#[tokio::test]
async fn plan_only_declines_file_changes_without_asking_and_reports_them() {
    let mut setup = Setup::new();
    let choice = Choice {
        model: Some("gpt-5.5-codex".into()),
        thinking: Some("high".into()),
        mode: Some(Mode::Plan),
    };
    setup
        .start_with(
            &fixture("plan-only"),
            "Plan how to retitle the README.",
            choice,
        )
        .await
        .expect("the turn starts");
    let mut reports = Vec::new();
    loop {
        match setup.event().await {
            Event::Notification { method, params } if method == "approval/declined" => {
                reports.push(params);
            }
            Event::Notification { method, .. } if method == "turn/completed" => break,
            Event::Request { method, .. } => panic!("Plan only asked the user with {method}"),
            Event::Notification { .. } => {}
        }
    }
    let thread = setup.thread();
    let turn = &thread.turns[0];
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.model.as_deref(), Some("gpt-5.5-codex"));
    assert_eq!(turn.thinking.as_deref(), Some("high"));
    assert_eq!(turn.mode, Some(Mode::Plan));
    assert_eq!(thread.thinking.as_deref(), Some("high"));
    assert_eq!(thread.mode, Some(Mode::Plan));

    let items = items(&thread);
    let approval = &of_type(&items, "approval")[0];
    assert_eq!(approval["status"], "completed");
    assert_eq!(
        approval["content"]["prompt"]["reason"],
        "Retitle the README"
    );
    assert_eq!(
        approval["content"]["decision"],
        json!({"option": "decline", "scope": {"type": "once"}})
    );
    assert_eq!(of_type(&items, "diff")[0]["status"], "failed");
    assert_eq!(
        reports,
        [json!({"task": "ta-1", "item": approval["id"], "reason": "plan_only"})]
    );
    // No rule was asked for and no user answer was reported.
    assert!(setup.matched.is_empty(), "{:?}", setup.matched);
    assert!(setup.approvals.is_empty(), "{:?}", setup.approvals);
    // The task never waited on the user.
    assert_eq!(setup.reports(), ["running", "review"]);
    setup.stop().await;
}

#[tokio::test]
async fn a_build_turn_after_plan_only_restores_the_workspace_sandbox_and_keeps_the_effort() {
    let mut setup = Setup::new();
    let completed = |turn: &str| {
        format!(
            "[[steps]]\nemit = '{{\"method\": \"turn/completed\", \"params\": {{\"threadId\": \"th-codex\", \"turn\": {{\"id\": \"{turn}\", \"status\": \"completed\", \"items\": []}}}}}}'\n"
        )
    };
    let second = r#"
[[steps]]
expect = '{"method": "turn/start", "params": {"threadId": "th-codex", "effort": "low", "sandboxPolicy": {"type": "workspaceWrite"}}}'
text = "Now make the change."
capture = { second_req = "/id" }

[[steps]]
emit = '''
{"id": "${second_req}", "result": {"turn": {"id": "tu-codex-2", "status": "inProgress", "items": []}}}
{"method": "turn/started", "params": {"threadId": "th-codex", "turn": {"id": "tu-codex-2", "status": "inProgress", "items": []}}}
'''
"#;
    let steps = format!(
        "{}\n{}\n{second}\n{}",
        handshake(r#"{"method": "thread/start"}"#),
        completed("tu-codex"),
        completed("tu-codex-2"),
    );
    let transcript = setup.transcript("plan-then-build", &steps);
    let plan = Choice {
        model: None,
        thinking: Some("low".into()),
        mode: Some(Mode::Plan),
    };
    setup
        .start_with(&transcript, "Plan the change.", plan)
        .await
        .expect("the plan turn starts");
    setup.completed().await;
    let build = Choice {
        mode: Some(Mode::Build),
        ..Choice::default()
    };
    setup
        .start_with(&transcript, "Now make the change.", build)
        .await
        .expect("the build turn starts");
    let thread = setup.completed().await;
    let modes: Vec<Option<Mode>> = thread.turns.iter().map(|turn| turn.mode).collect();
    assert_eq!(modes, [Some(Mode::Plan), Some(Mode::Build)]);
    assert_eq!(thread.turns[1].thinking.as_deref(), Some("low"));
    assert_eq!(thread.turns[1].model.as_deref(), Some("gpt-5.5-codex"));
    assert_eq!(thread.mode, Some(Mode::Build));
    setup.stop().await;
}
