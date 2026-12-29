//! The drafts and their prompt alone, and the whole path of a batch to
//! `angelia-fake-agent` playing Claude Code and Codex under ADR 0040. Each
//! agent's transcript expects the rendered prompt as its text, so a prompt
//! that differs fails the turn.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use angelia_protocol::environment::EnvironmentSource;
use angelia_protocol::method::TurnStartParams;
use angelia_protocol::repository::Vcs;
use angelia_protocol::session::{ItemContent, TurnId, TurnStatus};
use angelia_protocol::workspace::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::*;
use crate::agent::{Supervisor, claude};
use crate::environment::ResolvedEnvironment;
use crate::repository::tests::TempDir;
use crate::session::{Sessions, TurnContext};

/// How long a test waits for the fake agent, whose first start can be slow
/// on a host that checks each new binary.
const PATIENCE: Duration = Duration::from_secs(60);

fn comment(path: &str, side: ReviewSide, start: u64, end: u64, text: &str) -> ReviewComment {
    ReviewComment {
        path: path.into(),
        side,
        start,
        end,
        text: text.into(),
    }
}

/// Three comments on two files, saved in an order the prompt sorts.
fn comments() -> Vec<ReviewComment> {
    vec![
        comment(
            "src/main.rs",
            ReviewSide::New,
            10,
            12,
            "Rename `run` to `serve`.\n\nIt also listens.",
        ),
        comment(
            "src/lib.rs",
            ReviewSide::New,
            7,
            7,
            "Return the error here.",
        ),
        comment("src/lib.rs", ReviewSide::Old, 4, 6, "Keep these checks."),
    ]
}

/// The prompt of [`comments`] after the message `Two files need work.`
const PROMPT: &str = "Two files need work.

The reviewer left 3 comments on your changes. Each names a path relative to the workspace root and lines of the file as the reviewer read it. Removed lines are lines of the file at the commit the task started from.

## `src/lib.rs`, removed lines 4 to 6

> Keep these checks.

## `src/lib.rs`, line 7

> Return the error here.

## `src/main.rs`, lines 10 to 12

> Rename `run` to `serve`.
>
> It also listens.
";

fn save(task: &str, revision: u64, comments: Vec<ReviewComment>) -> ReviewSaveParams {
    ReviewSaveParams {
        task: task.into(),
        revision,
        comments,
    }
}

fn submit(task: &str, revision: u64) -> ReviewSubmitParams {
    ReviewSubmitParams {
        task: task.into(),
        revision,
        message: Some("Two files need work.".into()),
        agent: None,
    }
}

#[test]
fn the_prompt_sorts_the_comments_and_quotes_each() {
    assert_eq!(
        render(Some("  Two files need work.\n"), &comments()),
        PROMPT
    );
    let one = render(None, &[comment("a`b", ReviewSide::New, 1, 1, "Odd name.")]);
    assert_eq!(
        one,
        "The reviewer left a comment on your changes. Each names a path relative to the workspace root and lines of the file as the reviewer read it. Removed lines are lines of the file at the commit the task started from.\n\n## `` a`b ``, line 1\n\n> Odd name.\n"
    );
    assert_eq!(
        render(Some(" "), &comments()),
        PROMPT["Two files need work.\n\n".len()..]
    );
}

#[tokio::test]
async fn drafts_survive_a_restart_and_refuse_an_old_revision() {
    let temp = TempDir::new();
    let state = temp.dir("state");
    let reviews = Reviews::load(&state).unwrap();
    let empty = reviews.read(&"ta-1".into()).await;
    assert_eq!((empty.revision, empty.comments.len()), (0, 0));

    let saved = reviews.save(save("ta-1", 0, comments())).await.unwrap();
    assert_eq!(saved.revision, 1);
    let stale = reviews.save(save("ta-1", 0, Vec::new())).await.unwrap_err();
    let error = stale.to_error_object();
    assert_eq!(error.code, error_code::REVIEW_STALE);
    assert_eq!(error.data, Some(serde_json::to_value(&saved).unwrap()));
    drop(reviews);

    let reviews = Reviews::load(&state).unwrap();
    assert_eq!(reviews.read(&"ta-1".into()).await, saved);
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(state.join(FILE)).unwrap().permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);

    reviews.archived(&"ta-1".into()).await;
    let reviews = Reviews::load(&state).unwrap();
    assert_eq!(reviews.read(&"ta-1".into()).await.revision, 0);
}

#[tokio::test]
async fn a_comment_needs_a_relative_path_a_range_and_text() {
    let temp = TempDir::new();
    let reviews = Reviews::load(&temp.dir("state")).unwrap();
    for bad in [
        comment("", ReviewSide::New, 1, 1, "x"),
        comment("/etc/passwd", ReviewSide::New, 1, 1, "x"),
        comment("a\nb", ReviewSide::New, 1, 1, "x"),
        comment("a", ReviewSide::New, 0, 1, "x"),
        comment("a", ReviewSide::New, 3, 2, "x"),
        comment("a", ReviewSide::Old, 1, 1, " \n"),
    ] {
        let error = reviews.save(save("ta-1", 0, vec![bad.clone()])).await;
        let error = error.expect_err(&format!("{bad:?}")).to_error_object();
        assert_eq!(error.code, error_code::INVALID_PARAMS, "{bad:?}");
    }
    assert_eq!(reviews.read(&"ta-1".into()).await.revision, 0);
}

#[tokio::test]
async fn a_batch_keeps_what_was_saved_while_it_went_out() {
    let temp = TempDir::new();
    let reviews = Reviews::load(&temp.dir("state")).unwrap();
    let error = reviews.batch(&submit("ta-1", 0)).await.err().unwrap();
    assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
    reviews.save(save("ta-1", 0, comments())).await.unwrap();
    let error = reviews.batch(&submit("ta-1", 0)).await.err().unwrap();
    assert_eq!(error.to_error_object().code, error_code::REVIEW_STALE);

    let batch = reviews.batch(&submit("ta-1", 1)).await.unwrap();
    assert_eq!(batch.text, PROMPT);
    let error = reviews.batch(&submit("ta-1", 1)).await.err().unwrap();
    assert_eq!(error.to_error_object().code, error_code::AGENT_REFUSED);
    let mut more = comments();
    more.push(comment("README.md", ReviewSide::New, 1, 1, "Say it."));
    reviews.save(save("ta-1", 1, more)).await.unwrap();
    let left = reviews.sent(batch).await;
    assert_eq!(left.revision, 3);
    assert_eq!(
        left.comments,
        [comment("README.md", ReviewSide::New, 1, 1, "Say it.")]
    );

    let batch = reviews.batch(&submit("ta-1", 3)).await.unwrap();
    drop(batch);
    assert!(
        reviews.batch(&submit("ta-1", 3)).await.is_ok(),
        "a batch that is dropped unsent lets the next one through"
    );
}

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

/// A short directory for the permission sockets of `claude`, since a socket
/// path has a limit of about 100 bytes.
struct Sockets(PathBuf);

impl Drop for Sockets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A daemon whose agent directory links `agent` to the fake agent, with
/// the workspace of task `ta-1`, its sessions and its drafts.
struct Setup {
    temp: TempDir,
    _sockets: Sockets,
    state: PathBuf,
    workspace: Workspace,
    supervisor: Supervisor,
    sessions: Sessions,
    receiver: broadcast::Receiver<String>,
}

impl Setup {
    fn new(agent: &str) -> Self {
        let temp = TempDir::new();
        let state = temp.dir("state");
        let enrollment =
            json!({"coordinator": "http://127.0.0.1:1/", "daemon_id": "d-1", "tenant": "default"});
        std::fs::write(state.join(enroll::ENROLLMENT_FILE), enrollment.to_string()).unwrap();
        let agents = temp.dir("agents");
        std::os::unix::fs::symlink(built("angelia-fake-agent"), agents.join(agent)).unwrap();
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
        let sockets = Sockets(PathBuf::from(format!(
            "/tmp/ar-{}-{agent}",
            std::process::id()
        )));
        let options = claude::Options {
            relay: Some(built("angelia-daemon")),
            sockets: sockets.0.clone(),
            prompt_timeout: claude::PROMPT_TIMEOUT,
        };
        let sessions = Sessions::new(supervisor.clone(), options, notices);
        Self {
            temp,
            _sockets: sockets,
            state,
            workspace,
            supervisor,
            sessions,
            receiver,
        }
    }

    fn transcript(&self, protocol: &str, steps: &str) -> PathBuf {
        let path = self.temp.0.join(format!("{protocol}.toml"));
        let header = format!("format = 1\nprotocol = \"{protocol}\"\n");
        std::fs::write(&path, header + steps).unwrap();
        path
    }

    /// Saves the drafts, reads them back after a restart of the store, and
    /// sends them to `agent` as a client's `review/submit` does.
    async fn send(&mut self, agent: &str, transcript: &Path) -> (TurnId, Review) {
        let reviews = Reviews::load(&self.state).unwrap();
        reviews.save(save("ta-1", 0, comments())).await.unwrap();
        drop(reviews);
        let reviews = Reviews::load(&self.state).unwrap();
        let batch = reviews.batch(&submit("ta-1", 1)).await.unwrap();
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
        let params = TurnStartParams {
            text: batch.text.clone(),
            agent: Some(agent.to_owned()),
            ..TurnStartParams::default()
        };
        let (tenant, task) = ("default".into(), "ta-1".into());
        let started = self.sessions.turn(&tenant, &task, params, context);
        let started = tokio::time::timeout(PATIENCE, started)
            .await
            .expect("the turn starts in time")
            .expect("the turn starts");
        let left = reviews.sent(batch).await;
        assert_eq!(
            Reviews::load(&self.state)
                .unwrap()
                .read(&"ta-1".into())
                .await,
            left,
            "the file no longer holds the sent comments"
        );
        (started.turn, left)
    }

    /// Waits for `turn/completed` and returns the turn's status and the
    /// text of its user message.
    async fn completed(&mut self) -> (TurnStatus, String) {
        loop {
            let text = tokio::time::timeout(PATIENCE, self.receiver.recv())
                .await
                .expect("the turn ends in time")
                .unwrap();
            let envelope: Value = serde_json::from_str(&text).unwrap();
            if envelope["routing"]["kind"] == "turn/completed" {
                break;
            }
        }
        let thread = self.sessions.read(&"ta-1".into());
        let turn = &thread.turns[0];
        let prompt = turn
            .items
            .iter()
            .find_map(|item| match &item.content {
                ItemContent::UserMessage { text } => Some(text.clone()),
                _ => None,
            })
            .expect("a user message");
        (turn.status, prompt)
    }
}

/// The rendered prompt as a TOML string, which a JSON string is.
fn prompt_toml() -> String {
    serde_json::to_string(PROMPT).unwrap()
}

#[tokio::test]
async fn a_batch_reaches_claude_code_as_one_prompt() {
    let mut setup = Setup::new("claude");
    let transcript = setup.transcript(
        "claude",
        &format!(
            r#"
[vars]
session_id = "5f0c9a52-8a43-4f6e-9a49-0b3b4a8f2c10"
model = "claude-opus-5-6"

[[steps]]
expect = '{{"type": "user", "message": {{"role": "user"}}}}'
text = {prompt}

[[steps]]
emit = '''
{{"type": "system", "subtype": "init", "cwd": "${{cwd}}", "model": "${{model}}", "tools": [], "permissionMode": "default"}}
{{"type": "assistant", "parent_tool_use_id": null, "message": {{"id": "msg_01", "type": "message", "role": "assistant", "model": "${{model}}", "content": [{{"type": "text", "text": "Done."}}]}}}}
{{"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed", "result": "Done.", "total_cost_usd": 0.01, "usage": {{"input_tokens": 3, "output_tokens": 2}}}}
'''
"#,
            prompt = prompt_toml()
        ),
    );
    let (turn, left) = setup.send("claude", &transcript).await;
    assert_eq!((left.revision, left.comments.len()), (2, 0));
    let (status, prompt) = setup.completed().await;
    assert_eq!(
        status,
        TurnStatus::Completed,
        "the agent read the prompt it expects"
    );
    assert_eq!(prompt, PROMPT);
    assert_eq!(setup.sessions.read(&"ta-1".into()).turns[0].id, turn);
    setup.supervisor.archived(&"ta-1".into()).await;
}

#[tokio::test]
async fn a_batch_reaches_codex_as_one_prompt() {
    let mut setup = Setup::new("codex");
    let transcript = setup.transcript(
        "codex",
        &format!(
            r#"
[vars]
thread_id = "019b4f2a-1c00-7000-8000-000000000001"
session_id = "019b4f2a-1c00-7000-8000-0000000000a1"
turn_id = "019b4f2a-1c00-7000-8000-000000000101"
model = "gpt-5.5-codex"
version = "0.179.0"

[[steps]]
expect = '{{"method": "initialize", "params": {{"clientInfo": {{}}}}}}'
capture = {{ init_id = "/id", client = "/params/clientInfo/name" }}

[[steps]]
emit = '''
{{"id": "${{init_id}}", "result": {{"codexHome": "${{codex_home}}", "platformFamily": "unix", "platformOs": "${{platform_os}}",
 "userAgent": "${{client}}/${{version}} (${{platform_os}})"}}}}
'''

[[steps]]
expect = '{{"method": "initialized"}}'

[[steps]]
expect = '{{"method": "thread/start"}}'
capture = {{ start_id = "/id" }}

[[steps]]
emit = '''
{{"id": "${{start_id}}", "result": {{
  "thread": {{"id": "${{thread_id}}", "sessionId": "${{session_id}}", "cwd": "${{cwd}}", "model": "${{model}}", "modelProvider": "openai",
    "preview": "", "ephemeral": false, "createdAt": 1798000000, "updatedAt": 1798000000, "status": {{"type": "idle"}},
    "source": "appServer", "cliVersion": "${{version}}", "turns": []}},
  "model": "${{model}}", "modelProvider": "openai", "cwd": "${{cwd}}", "approvalPolicy": "on-request", "approvalsReviewer": "user",
  "sandbox": {{"type": "workspaceWrite", "writableRoots": ["${{cwd}}"], "networkAccess": false, "excludeTmpdirEnvVar": false, "excludeSlashTmp": false}},
  "reasoningEffort": "medium", "serviceTier": null}}}}
'''

[[steps]]
expect = '{{"method": "turn/start", "params": {{"threadId": "${{thread_id}}"}}}}'
text = {prompt}
capture = {{ turn_req = "/id", input = "/params/input" }}

[[steps]]
emit = '''
{{"id": "${{turn_req}}", "result": {{"turn": {{"id": "${{turn_id}}", "status": "inProgress", "error": null, "startedAt": 1798000010,
  "items": [{{"type": "userMessage", "id": "item-user-1", "content": "${{input}}"}}]}}}}}}
{{"method": "turn/started", "params": {{"threadId": "${{thread_id}}", "turn": {{"id": "${{turn_id}}", "status": "inProgress", "items": [], "error": null, "startedAt": 1798000010}}}}}}
{{"method": "item/started", "params": {{"threadId": "${{thread_id}}", "turnId": "${{turn_id}}", "startedAtMs": 1798000010000,
  "item": {{"type": "userMessage", "id": "item-user-1", "content": "${{input}}"}}}}}}
{{"method": "item/completed", "params": {{"threadId": "${{thread_id}}", "turnId": "${{turn_id}}", "completedAtMs": 1798000010000,
  "item": {{"type": "userMessage", "id": "item-user-1", "content": "${{input}}"}}}}}}
{{"method": "turn/completed", "params": {{"threadId": "${{thread_id}}", "turn": {{"id": "${{turn_id}}", "status": "completed", "items": [], "error": null,
  "startedAt": 1798000010, "completedAt": 1798000012, "durationMs": 2000}}}}}}
'''
"#,
            prompt = prompt_toml()
        ),
    );
    let (turn, left) = setup.send("codex", &transcript).await;
    assert_eq!((left.revision, left.comments.len()), (2, 0));
    let (status, prompt) = setup.completed().await;
    assert_eq!(
        status,
        TurnStatus::Completed,
        "the agent read the prompt it expects"
    );
    assert_eq!(prompt, PROMPT);
    assert_eq!(setup.sessions.read(&"ta-1".into()).turns[0].id, turn);
    setup.supervisor.archived(&"ta-1".into()).await;
}
