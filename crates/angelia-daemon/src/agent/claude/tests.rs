//! The Claude Code adapter against `angelia-fake-agent`, which a link named
//! `claude` in the agent directory runs under ADR 0040, with the Claude
//! fixtures of the fake agent and transcripts of the tests' own.
//!
//! The permission prompts travel the whole path. The fake agent starts
//! `angelia-daemon mcp-relay` from the daemon's own build, which cargo
//! builds beside these tests for the relay's integration test.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use angelia_protocol::environment::EnvironmentSource;
use angelia_protocol::method::TurnStartParams;
use angelia_protocol::repository::Vcs;
use angelia_protocol::session::{
    FileChangeKind, Item, ItemContent, ItemStatus, Mode, TodoStatus, Turn, TurnId, TurnStatus,
};
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{Id, Response, TenantId};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::Options;
use crate::agent::Supervisor;
use crate::enroll;
use crate::environment::ResolvedEnvironment;
use crate::repository::tests::TempDir;
use crate::session::{Sessions, TurnContext};

/// How long a test waits for one message.
const WAIT: Duration = Duration::from_secs(30);

/// A binary cargo builds beside the daemon's tests in `target/<profile>`.
fn built(name: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().and_then(Path::parent).unwrap();
    let path = profile.join(name);
    assert!(
        path.exists(),
        "{} is missing, so build it with `cargo build -p {name}`",
        path.display()
    );
    path
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../angelia-fake-agent/transcripts/claude")
        .join(format!("{name}.toml"))
}

/// A short directory for the sockets, since a socket path has a limit of
/// about 100 bytes and the temporary directory of macOS is long.
struct Sockets(PathBuf);

impl Sockets {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self(PathBuf::from(format!(
            "/tmp/ad-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}

impl Drop for Sockets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A daemon with an enrollment, an agent directory, the workspace of task
/// `ta-1` and a session layer.
struct Setup {
    temp: TempDir,
    _sockets: Sockets,
    workspace: Workspace,
    supervisor: Supervisor,
    sessions: Sessions,
    receiver: broadcast::Receiver<String>,
    /// Every envelope the daemon sent, in order.
    log: Vec<Value>,
    /// The rule the coordinator returns for the next `rule/match`, which
    /// [`Setup::next`] answers as the coordinator does. Without one it
    /// returns no rule.
    rule: Option<Value>,
}

impl Setup {
    fn new() -> Self {
        Self::with_prompt_timeout(super::PROMPT_TIMEOUT)
    }

    /// A setup whose permission prompts wait `prompt_timeout` for an answer.
    fn with_prompt_timeout(prompt_timeout: Duration) -> Self {
        let temp = TempDir::new();
        let state = temp.dir("state");
        let enrollment =
            json!({"coordinator": "http://127.0.0.1:1/", "daemon_id": "d-1", "tenant": "default"});
        std::fs::write(state.join(enroll::ENROLLMENT_FILE), enrollment.to_string()).unwrap();
        let agents = temp.dir("agents");
        std::os::unix::fs::symlink(built("angelia-fake-agent"), agents.join("claude")).unwrap();
        let workspace = Workspace {
            task: "ta-1".into(),
            repository: "re-1".into(),
            vcs: Vcs::Git,
            path: temp.dir("workspace").to_str().unwrap().to_owned(),
            base: "0".repeat(40),
        };
        let (notices, receiver) = broadcast::channel(4096);
        let supervisor = Supervisor::new(Some(agents), &state, notices.clone())
            .with_grace(Duration::from_millis(300));
        let sockets = Sockets::new();
        let options = Options {
            relay: Some(built("angelia-daemon")),
            sockets: sockets.0.clone(),
            prompt_timeout,
        };
        let sessions = Sessions::new(supervisor.clone(), options, notices);
        Self {
            temp,
            _sockets: sockets,
            workspace,
            supervisor,
            sessions,
            receiver,
            log: Vec::new(),
            rule: None,
        }
    }

    /// Writes a transcript of the tests' own and returns its path.
    fn transcript(&self, name: &str, steps: &str) -> PathBuf {
        let path = self.temp.0.join(format!("{name}.toml"));
        std::fs::write(&path, format!("format = 1\nprotocol = \"claude\"\n{steps}")).unwrap();
        path
    }

    /// Starts a turn whose process, if it starts one, replays `transcript`.
    async fn turn(
        &self,
        transcript: &Path,
        text: &str,
    ) -> Result<TurnId, angelia_protocol::ErrorObject> {
        let params = TurnStartParams {
            text: text.to_owned(),
            agent: Some("claude".to_owned()),
            ..TurnStartParams::default()
        };
        self.turn_with(transcript, params).await
    }

    /// Starts a turn with `params`, whose process, if it starts one,
    /// replays `transcript`.
    async fn turn_with(
        &self,
        transcript: &Path,
        params: TurnStartParams,
    ) -> Result<TurnId, angelia_protocol::ErrorObject> {
        let context = TurnContext {
            workspace: self.workspace.clone(),
            environment: ResolvedEnvironment {
                source: EnvironmentSource::Flake,
                set: BTreeMap::from([(
                    "ANGELIA_FAKE_AGENT_TRANSCRIPT".to_owned(),
                    transcript.to_str().unwrap().to_owned(),
                )]),
                unset: BTreeSet::new(),
            },
        };
        self.sessions
            .turn(&TenantId::from("default"), &"ta-1".into(), params, context)
            .await
            .map(|started| started.turn)
    }

    /// The next envelope of `kind`, keeping every envelope before it.
    async fn next(&mut self, kind: &str) -> Value {
        loop {
            let text = tokio::time::timeout(WAIT, self.receiver.recv())
                .await
                .unwrap_or_else(|_| panic!("no `{kind}` arrived after {:#?}", self.log))
                .unwrap();
            let envelope: Value = serde_json::from_str(&text).unwrap();
            self.log.push(envelope.clone());
            if envelope["routing"]["kind"] == "rule/match" {
                let rule = self.rule.take().unwrap_or(Value::Null);
                self.answer(&envelope, json!({"rule": rule}));
            }
            if envelope["routing"]["kind"] == kind {
                return envelope;
            }
        }
    }

    /// The params of the next `turn/completed`.
    async fn completed(&mut self) -> Turn {
        let envelope = self.next("turn/completed").await;
        serde_json::from_value(envelope["payload"]["params"]["turn"].clone()).unwrap()
    }

    /// Answers the request `request` with `result`.
    fn answer(&self, request: &Value, result: Value) {
        let id = request["payload"]["id"].as_str().unwrap();
        self.sessions
            .respond(Response::result(Id::from(id), result));
    }

    /// Answers the request `request` with `result` as the coordinator
    /// passes on the answer of the client connection `client`.
    fn answer_from(&self, request: &Value, client: &str, result: Value) {
        let mut routing: angelia_protocol::Routing =
            serde_json::from_value(request["routing"].clone()).unwrap();
        routing.client = Some(client.into());
        let id = request["payload"]["id"].as_str().unwrap();
        self.sessions
            .respond_from(&routing, Response::result(Id::from(id), result));
    }

    /// Answers the request `request` with the method not found error of
    /// the client connection `client`, as a client without a handler does.
    fn refuse_from(&self, request: &Value, client: &str) {
        let mut routing: angelia_protocol::Routing =
            serde_json::from_value(request["routing"].clone()).unwrap();
        routing.client = Some(client.into());
        let id = request["payload"]["id"].as_str().unwrap();
        self.sessions.respond_from(
            &routing,
            Response::error(
                Some(Id::from(id)),
                angelia_protocol::ErrorObject::new(
                    angelia_protocol::error_code::METHOD_NOT_FOUND,
                    "method not found",
                ),
            ),
        );
    }

    fn allow(&self, request: &Value) {
        self.answer(
            request,
            json!({"option": "allow", "scope": {"type": "once"}}),
        );
    }

    /// The items of turn `index` of the thread.
    fn items(&self, index: usize) -> Vec<Item> {
        self.sessions.read(&"ta-1".into()).turns[index]
            .items
            .clone()
    }

    /// What `find` finds in the items of the first turn, once it does.
    async fn eventually<T>(&self, find: impl Fn(&[Item]) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(found) = find(&self.items(0)) {
                return found;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{:#?}",
                self.items(0)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The task states the daemon reported so far.
    fn reports(&self) -> Vec<String> {
        self.log
            .iter()
            .filter(|envelope| envelope["routing"]["kind"] == "task/report")
            .map(|envelope| {
                envelope["payload"]["params"]["state"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    /// How many agent processes started.
    fn starts(&self) -> usize {
        self.log
            .iter()
            .filter(|envelope| {
                envelope["routing"]["kind"] == "agent/status"
                    && envelope["payload"]["params"]["state"] == "running"
            })
            .count()
    }

    /// Stops the agent, as an archive does.
    async fn finish(mut self) -> Vec<Value> {
        self.supervisor.archived(&"ta-1".into()).await;
        while let Ok(text) = self.receiver.try_recv() {
            self.log.push(serde_json::from_str(&text).unwrap());
        }
        self.log
    }
}

/// The item kinds in `items`, by their `type` on the wire.
fn kinds(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .map(|item| {
            serde_json::to_value(&item.content).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn tool_call(item: &Item) -> &angelia_protocol::session::ToolCall {
    match &item.content {
        ItemContent::ToolCall(call) => call,
        other => panic!("expected a tool call, got {other:?}"),
    }
}

fn text(item: &Item) -> &str {
    match &item.content {
        ItemContent::AgentMessage { text }
        | ItemContent::Thinking { text }
        | ItemContent::UserMessage { text } => text,
        other => panic!("expected text, got {other:?}"),
    }
}

#[tokio::test]
async fn two_turns_share_one_process_and_stream_their_text() {
    let mut setup = Setup::new();
    let transcript = fixture("text-turn");
    let first = setup
        .turn(&transcript, "What does this repository do?")
        .await
        .unwrap();
    let turn = setup.completed().await;
    assert_eq!(turn.id, first);
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.model.as_deref(), Some("claude-opus-5-6"));
    let usage = turn.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.cached_input_tokens,
            usage.output_tokens
        ),
        (4103, 0, 24)
    );
    assert_eq!(usage.context_window, Some(1_000_000));
    assert_eq!(usage.cost_usd, Some(0.0125));
    let items = setup.items(0);
    assert_eq!(kinds(&items), ["user_message", "thinking", "agent_message"]);
    assert_eq!(text(&items[0]), "What does this repository do?");
    assert_eq!(
        text(&items[1]),
        "The user wants a summary. The README describes it."
    );
    assert_eq!(text(&items[2]), "It is a demo service.");
    assert!(
        items
            .iter()
            .all(|item| item.status == ItemStatus::Completed)
    );
    let deltas: Vec<&str> = setup
        .log
        .iter()
        .filter(|envelope| envelope["routing"]["kind"] == "item/delta")
        .map(|envelope| envelope["payload"]["params"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        deltas,
        [
            "The user wants a summary. ",
            "The README describes it.",
            "It is a demo ",
            "service."
        ]
    );

    let second = setup.turn(&transcript, "Thanks.").await.unwrap();
    assert_ne!(second, first);
    let turn = setup.completed().await;
    assert_eq!(turn.status, TurnStatus::Completed);
    let cost = turn.usage.unwrap().cost_usd.unwrap();
    assert!(
        (cost - 0.0016).abs() < 1e-9,
        "the cost of the turn alone, not {cost}"
    );
    assert_eq!(text(&setup.items(1)[1]), "You are welcome.");
    assert_eq!(setup.starts(), 1, "one process holds the session");
    assert_eq!(setup.reports(), ["running", "review", "running", "review"]);
    let thread = setup.sessions.read(&"ta-1".into());
    assert_eq!(thread.turns.len(), 2);
    assert_eq!(thread.model.as_deref(), Some("claude-opus-5-6"));
    setup.finish().await;
}

#[tokio::test]
async fn an_allowed_command_runs_and_a_failed_one_reports_its_status() {
    let mut setup = Setup::new();
    let transcript = fixture("bash-approval");
    let turn = setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    let params = &request["payload"]["params"];
    assert_eq!(params["turn"], turn.as_str());
    assert_eq!(params["prompt"]["tool"], "Bash");
    assert_eq!(params["prompt"]["title"], "ls");
    let ls = json!({"type": "call", "tool": "Bash", "input": {"command": "ls"}});
    assert_eq!(
        params["prompt"]["scopes"],
        json!([
            {"type": "once"},
            {"type": "task", "target": ls},
            {"type": "repository", "target": ls},
        ])
    );
    // The coordinator was asked for a rule first.
    let matched = setup
        .log
        .iter()
        .find(|envelope| envelope["routing"]["kind"] == "rule/match")
        .expect("a `rule/match` went out before the request");
    assert_eq!(
        matched["payload"]["params"],
        json!({"task": "ta-1", "item": params["item"], "call": {"tool": "Bash", "input": {"command": "ls"}}})
    );
    let options: Vec<&str> = params["prompt"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["id"].as_str().unwrap())
        .collect();
    assert_eq!(options, ["allow", "deny", "deny_and_stop"]);
    assert_eq!(setup.reports(), ["running", "waiting"]);

    // The call waits for the approval, which names it. The permission
    // prompt and the line of the call travel different pipes.
    let call = setup
        .eventually(|items| {
            items
                .iter()
                .find(|item| matches!(item.content, ItemContent::ToolCall(_)))
                .cloned()
        })
        .await;
    assert_eq!(call.status, ItemStatus::Pending);
    assert_eq!(params["prompt"]["call"], call.id.as_str());

    // A second turn waits for this one.
    let refused = setup.turn(&transcript, "And again.").await.unwrap_err();
    assert_eq!(refused.code, angelia_protocol::error_code::AGENT_REFUSED);

    setup.allow(&request);
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        [
            "user_message",
            "tool_call",
            "approval",
            "tool_call",
            "agent_message"
        ]
    );
    let listed = tool_call(&items[1]);
    assert_eq!(items[1].status, ItemStatus::Completed);
    assert_eq!(
        (listed.output.as_deref(), listed.exit_code),
        (Some("README.md\nsrc"), Some(0))
    );
    let ItemContent::Approval(approval) = &items[2].content else {
        unreachable!()
    };
    assert_eq!(items[2].status, ItemStatus::Completed);
    assert_eq!(approval.decision.as_ref().unwrap().option, "allow");
    let missing = tool_call(&items[3]);
    assert_eq!(items[3].status, ItemStatus::Failed);
    assert_eq!(missing.title, "ls missing");
    assert_eq!(missing.exit_code, Some(2));
    assert_eq!(setup.reports(), ["running", "waiting", "running", "review"]);
    setup.finish().await;
}

/// A rule as the coordinator returns it from `rule/match`.
fn rule(effect: &str) -> Value {
    json!({
        "id": "0190a8b4-0000-7000-8000-00000000r001",
        "scope": {"type": "task", "target": {"type": "call", "tool": "Bash", "input": {"command": "ls"}}},
        "effect": effect,
        "task": "ta-1",
        "daemon": "d-1",
        "repository": "re-1",
        "user": "0190a8b4-0000-7000-8000-000000000000",
        "created_at": 1_800_000_000_000_u64,
    })
}

#[tokio::test]
async fn a_rule_answers_the_call_without_asking() {
    let mut setup = Setup::new();
    setup.rule = Some(rule("allow"));
    let transcript = fixture("bash-approval");
    setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    let kinds_sent: Vec<&str> = setup
        .log
        .iter()
        .filter_map(|envelope| envelope["routing"]["kind"].as_str())
        .collect();
    assert!(kinds_sent.contains(&"rule/match"), "{kinds_sent:?}");
    assert!(!kinds_sent.contains(&"approval/request"), "{kinds_sent:?}");
    assert!(!kinds_sent.contains(&"approval/report"), "{kinds_sent:?}");
    let items = setup.items(0);
    let ItemContent::Approval(approval) = &items[2].content else {
        panic!("{:#?}", items[2]);
    };
    assert_eq!(items[2].status, ItemStatus::Completed);
    let decision = approval.decision.as_ref().unwrap();
    assert_eq!(decision.option, "allow");
    assert_eq!(
        decision.rule.as_ref().map(|rule| rule.as_str()),
        Some("0190a8b4-0000-7000-8000-00000000r001")
    );
    assert_eq!(
        serde_json::to_value(&decision.scope).unwrap(),
        rule("allow")["scope"]
    );
    assert_eq!(items[1].status, ItemStatus::Completed);
    setup.finish().await;
}

#[tokio::test]
async fn a_rule_that_rejects_denies_the_call() {
    let mut setup = Setup::new();
    setup.rule = Some(rule("reject"));
    setup
        .turn(
            &fixture("bash-approval"),
            "List the files in the workspace.",
        )
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(items[1].status, ItemStatus::Failed);
    assert_eq!(
        tool_call(&items[1]).output.as_deref(),
        Some("An approval rule denied this tool call.")
    );
    setup.finish().await;
}

#[tokio::test]
async fn an_answer_is_reported_with_its_client_and_scope() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("bash-approval"),
            "List the files in the workspace.",
        )
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    let scope = request["payload"]["params"]["prompt"]["scopes"][2].clone();
    assert_eq!(scope["type"], "repository");
    // An answer under another kind is not an answer to this request.
    let mut forged = request.clone();
    forged["routing"]["kind"] = json!("rule/match");
    setup.answer_from(&forged, "c-1", json!({"rule": rule("allow")}));
    setup.answer_from(&request, "c-7", json!({"option": "allow", "scope": scope}));
    let report = setup.next("approval/report").await;
    assert_eq!(
        report["payload"]["params"],
        json!({
            "task": "ta-1",
            "item": request["payload"]["params"]["item"],
            "request": request["payload"]["id"],
            "client": "c-7",
            "effect": "allow",
            "scope": scope,
        })
    );
    assert_eq!(setup.completed().await.status, TurnStatus::Completed);
    let items = setup.items(0);
    let ItemContent::Approval(approval) = &items[2].content else {
        panic!("{:#?}", items[2]);
    };
    let decision = approval.decision.as_ref().unwrap();
    assert_eq!(decision.rule, None);
    assert_eq!(serde_json::to_value(&decision.scope).unwrap(), scope);
    setup.finish().await;
}

#[tokio::test]
async fn a_client_without_a_handler_does_not_answer_for_the_user() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("bash-approval"),
            "List the files in the workspace.",
        )
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    setup.refuse_from(&request, "c-cli");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let items = setup.items(0);
    assert_eq!(items[2].status, ItemStatus::Pending, "{:#?}", items[2]);
    setup.answer_from(
        &request,
        "c-web",
        json!({"option": "allow", "scope": {"type": "once"}}),
    );
    let report = setup.next("approval/report").await;
    assert_eq!(report["payload"]["params"]["client"], "c-web");
    assert_eq!(report["payload"]["params"]["effect"], "allow");
    assert_eq!(setup.completed().await.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(items[1].status, ItemStatus::Completed, "{:#?}", items[1]);
    assert_eq!(items[2].status, ItemStatus::Completed, "{:#?}", items[2]);
    setup.finish().await;
}

#[tokio::test]
async fn a_client_without_a_handler_does_not_answer_a_question() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("ask-user-question"),
            "Set up storage for the service.",
        )
        .await
        .unwrap();
    let request = setup.next("ask/request").await;
    setup.refuse_from(&request, "c-cli");
    setup.answer_from(
        &request,
        "c-web",
        json!({"answers": [{"question": "q1", "choices": ["c2"]}]}),
    );
    setup.completed().await;
    let items = setup.items(0);
    assert_eq!(items[1].status, ItemStatus::Completed);
    assert_eq!(text(&items[2]), "The service will use Postgres.");
    setup.finish().await;
}

#[tokio::test]
async fn a_client_that_reads_the_thread_later_answers_the_waiting_approval() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("bash-approval"),
            "List the files in the workspace.",
        )
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    assert_eq!(request["routing"].get("client"), None);
    // The only client so far has no handler.
    setup.refuse_from(&request, "c-cli");

    // A page that loads now reads the thread and receives the request.
    let thread = setup.sessions.read(&"ta-1".into());
    assert_eq!(thread.turns[0].items[2].status, ItemStatus::Pending);
    setup
        .sessions
        .send_waiting_to(&"ta-1".into(), &"c-late".into());
    let again = setup.next("approval/request").await;
    assert_eq!(again["routing"]["client"], "c-late");
    assert_eq!(again["payload"], request["payload"]);

    setup.answer_from(
        &again,
        "c-late",
        json!({"option": "allow", "scope": {"type": "once"}}),
    );
    let report = setup.next("approval/report").await;
    assert_eq!(report["payload"]["params"]["client"], "c-late");
    assert_eq!(
        report["payload"]["params"]["request"],
        request["payload"]["id"]
    );
    assert_eq!(setup.completed().await.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(items[1].status, ItemStatus::Completed, "{:#?}", items[1]);
    setup.finish().await;
}

#[tokio::test]
async fn a_denied_command_fails_and_the_turn_goes_on() {
    let mut setup = Setup::new();
    let transcript = fixture("bash-approval");
    setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    setup.answer(
        &request,
        json!({"option": "deny", "scope": {"type": "once"}}),
    );
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        ["user_message", "tool_call", "approval", "agent_message"]
    );
    assert_eq!(items[1].status, ItemStatus::Failed);
    assert_eq!(
        tool_call(&items[1]).output.as_deref(),
        Some("The user denied this tool call.")
    );
    assert_eq!(text(&items[3]), "I will not list the files.");
    setup.finish().await;
}

#[tokio::test]
async fn deny_and_stop_interrupts_the_turn() {
    let mut setup = Setup::new();
    let transcript = fixture("bash-approval");
    setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    setup.answer(
        &request,
        json!({"option": "deny_and_stop", "scope": {"type": "once"}}),
    );
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    setup.finish().await;
}

#[tokio::test]
async fn an_answer_the_request_did_not_offer_denies_the_call() {
    let mut setup = Setup::new();
    let transcript = fixture("bash-approval");
    setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    setup.answer(
        &request,
        json!({"option": "allow", "scope": {"type": "task", "target": {"type": "call", "tool": "Bash", "input": {}}}}),
    );
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    let items = setup.items(0);
    assert_eq!(items[1].status, ItemStatus::Failed);
    assert_eq!(text(items.last().unwrap()), "I will not list the files.");
    setup.finish().await;
}

#[tokio::test]
async fn file_edits_are_diffs_with_their_patches() {
    let mut setup = Setup::new();
    let transcript = fixture("write-edit");
    setup
        .turn(&transcript, "Create notes.md, then retitle it.")
        .await
        .unwrap();
    let write = setup.next("approval/request").await;
    assert_eq!(write["payload"]["params"]["prompt"]["tool"], "Write");
    assert_eq!(write["payload"]["params"]["prompt"]["title"], "notes.md");
    let proposed = setup.eventually(|items| items.get(1).cloned()).await;
    let ItemContent::Diff(diff) = &proposed.content else {
        panic!("{proposed:?}")
    };
    assert_eq!(diff.changes[0].path, "notes.md");
    assert_eq!(diff.changes[0].change, FileChangeKind::Add);
    assert_eq!(
        diff.changes[0].diff,
        "@@ -0,0 +1,3 @@\n+# Notes\n+\n+First entry.\n"
    );
    let _ = proposed;
    setup.allow(&write);
    let edit = setup.next("approval/request").await;
    assert_eq!(edit["payload"]["params"]["prompt"]["tool"], "Edit");
    setup.allow(&edit);
    setup.completed().await;

    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        [
            "user_message",
            "diff",
            "approval",
            "diff",
            "approval",
            "agent_message"
        ]
    );
    let ItemContent::Diff(created) = &items[1].content else {
        unreachable!()
    };
    assert_eq!(items[1].status, ItemStatus::Completed);
    assert_eq!(created.changes[0].change, FileChangeKind::Add);
    let ItemContent::Diff(edited) = &items[3].content else {
        unreachable!()
    };
    assert_eq!(edited.changes[0].path, "notes.md");
    assert_eq!(edited.changes[0].change, FileChangeKind::Update);
    assert_eq!(
        edited.changes[0].diff,
        "@@ -1,3 +1,3 @@\n-# Notes\n+# Project notes\n \n First entry.\n"
    );
    setup.finish().await;
}

#[tokio::test]
async fn todo_write_replaces_the_plan() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("todo-write"), "Plan the release.")
        .await
        .unwrap();
    setup.completed().await;
    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        ["user_message", "todo_list", "todo_list", "agent_message"]
    );
    let ItemContent::TodoList(plan) = &items[2].content else {
        unreachable!()
    };
    let statuses: Vec<TodoStatus> = plan.entries.iter().map(|entry| entry.status).collect();
    assert_eq!(statuses, [TodoStatus::Completed, TodoStatus::InProgress]);
    assert_eq!(
        plan.entries[1].active_text.as_deref(),
        Some("Tagging the release")
    );
    setup.finish().await;
}

#[tokio::test]
async fn the_task_tools_build_the_plan_one_task_at_a_time() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("task-tools"), "Track the migration as a task.")
        .await
        .unwrap();
    setup.completed().await;
    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        [
            "user_message",
            "todo_list",
            "todo_list",
            "todo_list",
            "agent_message"
        ]
    );
    let status = |item: &Item| match &item.content {
        ItemContent::TodoList(plan) => {
            assert_eq!(plan.entries.len(), 1);
            assert_eq!(plan.entries[0].text, "Run the migration");
            plan.entries[0].status
        }
        other => panic!("{other:?}"),
    };
    let statuses: Vec<TodoStatus> = items[1..4].iter().map(status).collect();
    assert_eq!(
        statuses,
        [
            TodoStatus::Pending,
            TodoStatus::InProgress,
            TodoStatus::Completed
        ]
    );
    setup.finish().await;
}

#[tokio::test]
async fn questions_become_a_form_and_the_answers_reach_the_agent() {
    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("ask-user-question"),
            "Set up storage for the service.",
        )
        .await
        .unwrap();
    let request = setup.next("ask/request").await;
    let questions = &request["payload"]["params"]["questions"];
    assert_eq!(
        questions,
        &json!([{
            "id": "q1",
            "header": "Database",
            "text": "Which database should the service use?",
            "choices": [
                {"id": "c1", "label": "SQLite", "description": "One file next to the service"},
                {"id": "c2", "label": "Postgres", "description": "A separate server"},
            ],
            "multiple": false,
            "free_text": true,
        }])
    );
    assert_eq!(setup.reports(), ["running", "waiting"]);
    setup.answer(
        &request,
        json!({"answers": [{"question": "q1", "choices": ["c2"]}]}),
    );
    setup.completed().await;
    let items = setup.items(0);
    assert_eq!(kinds(&items), ["user_message", "ask_form", "agent_message"]);
    assert_eq!(items[1].status, ItemStatus::Completed);
    assert_eq!(text(&items[2]), "The service will use Postgres.");
    setup.finish().await;
}

#[tokio::test]
async fn an_unanswered_approval_stops_the_turn_before_claude_gives_up() {
    let mut setup = Setup::with_prompt_timeout(Duration::from_millis(300));
    setup
        .turn(
            &fixture("bash-approval"),
            "List the files in the workspace.",
        )
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    let items = setup.items(0);
    assert_eq!(kinds(&items), ["user_message", "tool_call", "approval"]);
    assert_eq!(items[1].status, ItemStatus::Failed);
    assert_eq!(items[2].status, ItemStatus::Failed);
    let ItemContent::Approval(approval) = &items[2].content else {
        panic!("{:?}", items[2]);
    };
    assert_eq!(approval.decision, None);
    assert_eq!(setup.reports(), ["running", "waiting", "running", "review"]);
    // An answer after the daemon gave up changes nothing.
    setup.allow(&request);
    assert_eq!(setup.items(0), items);
    setup.finish().await;
}

#[tokio::test]
async fn unanswered_questions_stop_the_turn_before_claude_gives_up() {
    let mut setup = Setup::with_prompt_timeout(Duration::from_millis(300));
    setup
        .turn(
            &fixture("ask-user-question"),
            "Set up storage for the service.",
        )
        .await
        .unwrap();
    setup.next("ask/request").await;
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    let items = setup.items(0);
    assert_eq!(kinds(&items), ["user_message", "ask_form"]);
    assert_eq!(items[1].status, ItemStatus::Failed);
    setup.finish().await;
}

#[test]
fn claude_waits_a_minute_longer_for_the_tool_than_a_prompt_waits() {
    let config = super::mcp_config(
        Path::new("/run/angelia-daemon"),
        Path::new("/tmp/1-1.sock"),
        super::PROMPT_TIMEOUT,
    );
    assert_eq!(
        config,
        json!({"mcpServers": {"angelia": {
            "type": "stdio",
            "command": "/run/angelia-daemon",
            "args": ["mcp-relay", "/tmp/1-1.sock"],
            "timeout": 86_460_000,
        }}})
    );
}

#[tokio::test]
async fn a_waiting_call_reports_progress_under_its_token() {
    let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
    let every = Duration::from_millis(20);
    let beat = super::permission::heartbeat(&sender, Some(json!(7)), every);
    tokio::pin!(beat);
    for progress in 1..=2 {
        let message = tokio::select! {
            never = &mut beat => match never {},
            message = received.recv() => message.unwrap(),
        };
        assert_eq!(
            message,
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {"progressToken": 7, "progress": progress},
            })
        );
    }

    let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
    let quiet = super::permission::heartbeat(&sender, None, every);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), quiet)
            .await
            .is_err()
    );
    assert!(received.try_recv().is_err());
}

#[tokio::test]
async fn an_interrupt_ends_the_turn_and_the_next_turn_resumes_the_session() {
    let mut setup = Setup::new();
    let first = setup
        .transcript(
            "first",
            r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'

[[steps]]
emit = '''
{"type": "system", "subtype": "init", "cwd": "${cwd}", "model": "claude-opus-5-6", "tools": [], "mcp_servers": [], "permissionMode": "default"}
{"type": "stream_event", "parent_tool_use_id": null, "event": {"type": "message_start", "message": {"id": "msg_1"}}}
{"type": "stream_event", "parent_tool_use_id": null, "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}}
{"type": "stream_event", "parent_tool_use_id": null, "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "${session_id}"}}}
'''

[[steps]]
signal = "SIGINT"

[[steps]]
emit = '''
{"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}}
{"type": "result", "subtype": "error_during_execution", "is_error": true, "terminal_reason": "aborted_streaming", "result": null, "errors": [], "usage": {"input_tokens": 3, "output_tokens": 4}, "modelUsage": {}, "permission_denials": []}
'''

[[steps]]
exit = 0
"#,
        );
    let second = setup.transcript(
        "second",
        r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'
text = "Go on."

[[steps]]
emit = '''
{"type": "system", "subtype": "init", "cwd": "${cwd}", "model": "claude-opus-5-6", "tools": [], "mcp_servers": [], "permissionMode": "default"}
{"type": "assistant", "parent_tool_use_id": null, "message": {"id": "msg_2", "type": "message", "role": "assistant", "content": [{"type": "text", "text": "${session_id}"}]}}
{"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed", "result": "", "usage": {"input_tokens": 3, "output_tokens": 4}, "modelUsage": {}, "permission_denials": []}
'''
"#,
    );
    let turn = setup.turn(&first, "Write a long story.").await.unwrap();
    setup.next("item/delta").await;
    setup
        .sessions
        .interrupt(&"ta-1".into(), &turn)
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    let session = text(&setup.items(0)[1]).to_owned();
    assert!(uuid::Uuid::parse_str(&session).is_ok(), "{session}");
    let exit = setup.next("agent/status").await;
    assert_eq!(exit["payload"]["params"]["state"], "exited");
    assert_eq!(exit["payload"]["params"]["code"], 0);

    let error = setup
        .sessions
        .interrupt(&"ta-1".into(), &turn)
        .await
        .unwrap_err();
    assert_eq!(error.code, angelia_protocol::error_code::AGENT_REFUSED);

    setup.turn(&second, "Go on.").await.unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed);
    assert_eq!(
        text(&setup.items(1)[1]),
        session,
        "the new process resumes the same session"
    );
    assert_eq!(setup.starts(), 2);
    setup.finish().await;
}

#[tokio::test]
async fn the_interrupt_fixture_ends_as_interrupted() {
    let mut setup = Setup::new();
    let turn = setup
        .turn(&fixture("interrupt"), "Write a long story.")
        .await
        .unwrap();
    setup.next("item/delta").await;
    setup
        .sessions
        .interrupt(&"ta-1".into(), &turn)
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    let items = setup.items(0);
    assert_eq!(kinds(&items), ["user_message", "agent_message"]);
    assert_eq!(text(&items[1]), "Once upon a time");
    setup.finish().await;
}

#[tokio::test]
async fn an_api_error_fails_the_turn() {
    let mut setup = Setup::new();
    setup
        .turn(&fixture("api-error"), "Summarize the open issues.")
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Failed);
    assert_eq!(
        completed.error.as_deref(),
        Some("API Error: 529 Overloaded")
    );
    assert_eq!(kinds(&setup.items(0)), ["user_message"]);
    setup.finish().await;
}

#[tokio::test]
async fn a_process_that_exits_during_a_turn_fails_it() {
    let mut setup = Setup::new();
    let transcript = setup.transcript(
        "crash",
        r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'

[[steps]]
emit = '{"type": "system", "subtype": "init", "cwd": "${cwd}", "model": "claude-opus-5-6", "tools": [], "mcp_servers": [], "permissionMode": "default"}'

[[steps]]
stderr = "out of memory"

[[steps]]
exit = 3
"#,
    );
    setup.turn(&transcript, "Build it.").await.unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Failed);
    assert_eq!(
        completed.error.as_deref(),
        Some("`claude` exited with status 3 during the turn: out of memory")
    );
    // The supervisor reports the exit before the turn ends.
    assert!(setup.log.iter().any(|envelope| {
        envelope["routing"]["kind"] == "agent/status" && envelope["payload"]["params"]["code"] == 3
    }));
    assert_eq!(setup.reports(), ["running", "review"]);
    setup.finish().await;
}

#[tokio::test]
async fn what_the_binary_reports_about_its_login_stays_on_the_daemon() {
    let mut setup = Setup::new();
    let secret = "sk-ant-oat01-SECRET";
    let transcript = setup.transcript(
        "login",
        &format!(
            r#"
[[steps]]
expect = '{{"type": "user", "message": {{"role": "user"}}}}'

[[steps]]
emit = '''
{{"type": "system", "subtype": "init", "cwd": "${{cwd}}", "model": "claude-opus-5-6", "tools": [], "mcp_servers": [], "permissionMode": "default", "apiKeySource": "{secret}", "account": {{"email": "user@example.com", "token": "{secret}"}}}}
{{"type": "system", "subtype": "auth_status", "token": "{secret}"}}
{{"type": "assistant", "parent_tool_use_id": null, "message": {{"id": "msg_1", "type": "message", "role": "assistant", "content": [{{"type": "text", "text": "Done."}}], "usage": {{"oauth": "{secret}"}}}}}}
{{"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed", "result": "Done.", "usage": {{"input_tokens": 1, "output_tokens": 1}}, "modelUsage": {{}}, "permission_denials": [], "credentials": "{secret}"}}
'''
"#
        ),
    );
    setup.turn(&transcript, "Hello.").await.unwrap();
    setup.completed().await;
    let log = setup.finish().await;
    for envelope in &log {
        let text = envelope.to_string();
        assert!(
            !text.contains(secret) && !text.contains("user@example.com"),
            "{text}"
        );
    }
    assert!(
        log.iter()
            .any(|envelope| envelope["routing"]["kind"] == "item/started")
    );
}

#[tokio::test]
async fn the_session_of_the_vm_test_runs_here_too() {
    let mut setup = Setup::new();
    let transcript =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../nix/tests/claude-session.toml");
    let turn = setup.turn(&transcript, "List the files.").await.unwrap();
    let request = setup.next("approval/request").await;
    setup.allow(&request);
    setup.next("item/delta").await;
    setup
        .sessions
        .interrupt(&"ta-1".into(), &turn)
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Interrupted);
    assert_eq!(
        kinds(&setup.items(0)),
        ["user_message", "tool_call", "approval", "agent_message"]
    );
    setup.finish().await;
}

/// Compares `thread` with the copy the browser tests of ADR 0077 serve in
/// `apps/web/e2e/threads/<name>.json`, or writes the copy when
/// `ANGELIA_WRITE_THREADS` is set.
fn browser_thread(name: &str, thread: &angelia_protocol::session::Thread) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/web/e2e/threads")
        .join(format!("{name}.json"));
    let text = serde_json::to_string_pretty(thread).unwrap() + "\n";
    if std::env::var_os("ANGELIA_WRITE_THREADS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        return;
    }
    let held = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        held == text,
        "{} differs from the thread this adapter records, so run this test \
         with ANGELIA_WRITE_THREADS=1 and commit the result:\n{text}",
        path.display()
    );
}

#[tokio::test]
async fn the_browser_tests_serve_the_threads_of_the_fixtures() {
    let mut setup = Setup::new();
    let transcript = fixture("text-turn");
    for prompt in ["What does this repository do?", "Thanks."] {
        setup.turn(&transcript, prompt).await.unwrap();
        setup.completed().await;
    }
    browser_thread("claude-text-turn", &setup.sessions.read(&"ta-1".into()));
    setup.finish().await;

    let mut setup = Setup::new();
    let transcript = fixture("bash-approval");
    setup
        .turn(&transcript, "List the files in the workspace.")
        .await
        .unwrap();
    let request = setup.next("approval/request").await;
    setup.allow(&request);
    setup.completed().await;
    browser_thread("claude-bash-approval", &setup.sessions.read(&"ta-1".into()));
    setup.finish().await;

    let mut setup = Setup::new();
    let transcript = fixture("write-edit");
    setup
        .turn(&transcript, "Create notes.md, then retitle it.")
        .await
        .unwrap();
    for _ in 0..2 {
        let request = setup.next("approval/request").await;
        setup.allow(&request);
    }
    setup.completed().await;
    browser_thread("claude-write-edit", &setup.sessions.read(&"ta-1".into()));
    setup.finish().await;

    let mut setup = Setup::new();
    setup
        .turn(&fixture("todo-write"), "Plan the release.")
        .await
        .unwrap();
    setup.completed().await;
    browser_thread("claude-todo-write", &setup.sessions.read(&"ta-1".into()));
    setup.finish().await;

    let mut setup = Setup::new();
    setup
        .turn(
            &fixture("ask-user-question"),
            "Set up storage for the service.",
        )
        .await
        .unwrap();
    let request = setup.next("ask/request").await;
    setup.answer(
        &request,
        json!({"answers": [{"question": "q1", "choices": ["c1"]}]}),
    );
    setup.completed().await;
    browser_thread(
        "claude-ask-user-question",
        &setup.sessions.read(&"ta-1".into()),
    );
    setup.finish().await;
}

/// The params of a turn that names `model` and `mode`.
fn controls(text: &str, model: Option<&str>, mode: Option<Mode>) -> TurnStartParams {
    TurnStartParams {
        text: text.to_owned(),
        agent: Some("claude".to_owned()),
        model: model.map(str::to_owned),
        mode,
        ..TurnStartParams::default()
    }
}

/// `turns` turns that each report the model and permission mode of the
/// flags and the session id as their text.
fn flag_turns(turns: usize) -> String {
    let turn = r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'

[[steps]]
emit = '''
{"type": "system", "subtype": "init", "cwd": "${cwd}", "model": "${model}", "tools": [], "mcp_servers": [], "permissionMode": "${permission_mode}"}
{"type": "assistant", "parent_tool_use_id": null, "message": {"id": "msg_1", "type": "message", "role": "assistant", "content": [{"type": "text", "text": "${session_id}"}]}}
{"type": "assistant", "parent_tool_use_id": null, "message": {"id": "msg_2", "type": "message", "role": "assistant", "content": [{"type": "text", "text": "${effort}"}]}}
{"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed", "result": "", "usage": {"input_tokens": 3, "output_tokens": 4}, "modelUsage": {}, "permission_denials": []}
'''
"#;
    format!(
        "[vars]\nmodel = \"{OPUS}\"\neffort = \"unset\"\n{}",
        turn.repeat(turns)
    )
}

const OPUS: &str = "claude-opus-5-6";
const SONNET: &str = "claude-sonnet-5-6";

#[tokio::test]
async fn a_change_of_model_level_or_mode_restarts_claude_with_resume() {
    let mut setup = Setup::new();
    let one = setup.transcript("one", &flag_turns(1));
    let two = setup.transcript("two", &flag_turns(2));

    setup.turn(&one, "Look around.").await.unwrap();
    let first = setup.completed().await;
    assert_eq!(first.status, TurnStatus::Completed);
    assert_eq!((first.model.as_deref(), first.mode), (Some(OPUS), None));
    let session = text(&setup.items(0)[1]).to_owned();
    assert_eq!(text(&setup.items(0)[2]), "unset");

    // Each change starts a process that resumes the session with new flags,
    // and each turn keeps what the turns before it chose.
    let changes = [
        (
            controls("Plan.", None, Some(Mode::Plan)),
            OPUS,
            "unset",
            Mode::Plan,
        ),
        (
            controls("Switch.", Some(SONNET), None),
            SONNET,
            "unset",
            Mode::Plan,
        ),
        (
            TurnStartParams {
                thinking: Some("high".into()),
                ..controls("Think.", None, None)
            },
            SONNET,
            "high",
            Mode::Plan,
        ),
        (
            controls("Build.", None, Some(Mode::Build)),
            SONNET,
            "high",
            Mode::Build,
        ),
    ];
    let count = changes.len();
    for (index, (params, ran_on, effort, ran_in)) in changes.into_iter().enumerate() {
        let transcript = if index + 1 == count { &two } else { &one };
        setup.turn_with(transcript, params).await.unwrap();
        let turn = setup.completed().await;
        assert_eq!(turn.status, TurnStatus::Completed, "{turn:?}");
        assert_eq!(turn.model.as_deref(), Some(ran_on));
        assert_eq!(turn.mode, Some(ran_in));
        let items = setup.items(index + 1);
        assert_eq!(text(&items[1]), session);
        assert_eq!(text(&items[2]), effort);
        assert_eq!(setup.starts(), index + 2);
    }

    // The same choice again keeps the process.
    setup
        .turn_with(&two, controls("Again.", None, Some(Mode::Build)))
        .await
        .unwrap();
    let last = setup.completed().await;
    assert_eq!(last.status, TurnStatus::Completed);
    assert_eq!(last.model.as_deref(), Some(SONNET));
    assert_eq!(last.thinking.as_deref(), Some("high"));
    assert_eq!(setup.starts(), count + 1);

    let thread = setup.sessions.read(&"ta-1".into());
    assert_eq!(
        (
            thread.model.as_deref(),
            thread.thinking.as_deref(),
            thread.mode
        ),
        (Some(SONNET), Some("high"), Some(Mode::Build))
    );
    // A stop for a restart reports no state, so each turn reports its own
    // `running` and `review` and nothing else.
    assert_eq!(setup.reports(), ["running", "review"].repeat(count + 2));
    let restarts = setup
        .log
        .iter()
        .filter(|envelope| {
            envelope["routing"]["kind"] == "agent/status"
                && envelope["payload"]["params"]["stopped"] == "restart"
        })
        .count();
    assert_eq!(restarts, count);
    setup.finish().await;
}

#[tokio::test]
async fn plan_only_declines_a_file_change_without_asking() {
    let mut setup = Setup::new();
    setup
        .turn_with(
            &fixture("plan-only"),
            controls("Plan a notes file.", Some(SONNET), Some(Mode::Plan)),
        )
        .await
        .unwrap();
    let declined = setup.next("approval/declined").await;
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Completed, "{completed:?}");
    assert_eq!(completed.model.as_deref(), Some(SONNET));
    assert_eq!(completed.mode, Some(Mode::Plan));

    let items = setup.items(0);
    assert_eq!(
        kinds(&items),
        ["user_message", "diff", "approval", "agent_message"]
    );
    assert_eq!(items[1].status, ItemStatus::Failed);
    let ItemContent::Approval(approval) = &items[2].content else {
        panic!("expected an approval, got {:?}", items[2]);
    };
    assert_eq!(items[2].status, ItemStatus::Completed);
    let decision = approval.decision.as_ref().unwrap();
    assert_eq!(decision.option, "deny");
    assert_eq!(decision.rule, None);
    assert_eq!(
        declined["payload"]["params"],
        json!({"task": "ta-1", "item": items[2].id, "reason": "plan_only"})
    );
    // No rule was asked for and no client was asked, and the task never
    // waited.
    let log = setup.finish().await;
    for kind in ["rule/match", "approval/request"] {
        assert!(
            !log.iter()
                .any(|envelope| envelope["routing"]["kind"] == kind),
            "{kind} was sent"
        );
    }
    assert!(!log.iter().any(|envelope| {
        envelope["routing"]["kind"] == "task/report"
            && envelope["payload"]["params"]["state"] == "waiting"
    }));
}

#[tokio::test]
async fn a_plan_only_turn_in_another_mode_is_stopped() {
    let mut setup = Setup::new();
    let transcript = setup.transcript(
        "default-mode",
        r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'

[[steps]]
emit = '{"type": "system", "subtype": "init", "cwd": "${cwd}", "model": "claude-opus-5-6", "tools": [], "mcp_servers": [], "permissionMode": "default"}'

[[steps]]
signal = "SIGINT"

[[steps]]
emit = '{"type": "result", "subtype": "error_during_execution", "is_error": true, "terminal_reason": "aborted_streaming", "result": null, "errors": [], "usage": {"input_tokens": 3, "output_tokens": 0}, "modelUsage": {}, "permission_denials": []}'

[[steps]]
exit = 0
"#,
    );
    setup
        .turn_with(&transcript, controls("Plan it.", None, Some(Mode::Plan)))
        .await
        .unwrap();
    let completed = setup.completed().await;
    assert_eq!(completed.status, TurnStatus::Failed);
    assert_eq!(
        completed.error.as_deref(),
        Some(
            "`claude` reported the permission mode `default` in Plan only, so the daemon stopped the turn"
        )
    );
    setup.finish().await;
}

#[test]
fn a_turn_with_an_unknown_model_or_level_is_refused() {
    let known = TurnStartParams {
        thinking: Some("xhigh".into()),
        ..controls("Hello.", Some(OPUS), Some(Mode::Plan))
    };
    assert!(super::unsupported(&known).is_ok());
    let level = TurnStartParams {
        thinking: Some("--dangerously-skip-permissions".into()),
        ..known.clone()
    };
    let error = super::unsupported(&level).unwrap_err();
    assert_eq!(error.code, angelia_protocol::error_code::INVALID_PARAMS);
    assert_eq!(
        error.message,
        "claude on this daemon offers no thinking level `--dangerously-skip-permissions`"
    );
    let model = TurnStartParams {
        model: Some("opus".into()),
        ..known
    };
    let error = super::unsupported(&model).unwrap_err();
    assert_eq!(error.code, angelia_protocol::error_code::INVALID_PARAMS);
    assert_eq!(
        error.message,
        "claude on this daemon offers no model `opus`"
    );
}

#[test]
fn the_models_carry_the_effort_levels_and_one_default() {
    let models = super::models();
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "claude-fable-5-2",
            "claude-opus-5-6",
            "claude-sonnet-5-6",
            "claude-haiku-5-5"
        ]
    );
    let defaults: Vec<&str> = models
        .iter()
        .filter(|model| model.default)
        .map(|model| model.id.as_str())
        .collect();
    assert_eq!(defaults, [OPUS]);
    for model in &models {
        let levels: Vec<&str> = model.levels.iter().map(|level| level.id.as_str()).collect();
        assert_eq!(levels, ["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(model.default_level, None);
    }
}

#[test]
fn the_flags_follow_the_choice() {
    let build = super::Choice::default();
    assert_eq!(build.args(), ["--permission-mode", "manual"]);
    let plan = super::Choice {
        model: Some(SONNET.into()),
        thinking: Some("max".into()),
        mode: Some(Mode::Plan),
    };
    assert_eq!(
        plan.args(),
        [
            "--permission-mode",
            "plan",
            "--model=claude-sonnet-5-6",
            "--effort=max",
            "--disallowedTools=Write,Edit,MultiEdit,NotebookEdit,ExitPlanMode",
        ]
    );
    // A build turn and a turn that names no mode share a process, and a
    // change of any member does not.
    let named = super::Choice {
        mode: Some(Mode::Build),
        ..build.clone()
    };
    assert!(build.serves(&named));
    assert!(!build.serves(&plan));
    assert!(!build.serves(&super::Choice {
        thinking: Some("low".into()),
        ..build.clone()
    }));
    assert!(!plan.serves(&super::Choice {
        mode: Some(Mode::Plan),
        ..build
    }));
}
