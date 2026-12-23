//! A driver that plays the daemon against `angelia-fake-agent`, and checks of
//! its output against the Claude Code and Codex specifications.
//!
//! Each test binary uses part of this module.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const BIN: &str = env!("CARGO_BIN_EXE_angelia-fake-agent");
const WAIT: Duration = Duration::from_secs(10);

/// The MCP server name and tool name the Claude tests configure.
pub const PROMPT_TOOL: &str = "mcp__angelia__approve";

pub fn fixture(protocol: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("transcripts")
        .join(protocol)
        .join(format!("{name}.toml"))
}

pub fn test_transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transcripts")
        .join(format!("{name}.toml"))
}

/// The Item kinds a fixture claims to cover.
pub fn covers(protocol: &str, name: &str) -> BTreeSet<String> {
    let text = std::fs::read_to_string(fixture(protocol, name)).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    doc["covers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| kind.as_str().unwrap().to_owned())
        .collect()
}

/// A directory removed when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "angelia-fake-agent-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The permission prompt server the daemon hosts, reached through two FIFOs
/// and a `sh` relay that the fake agent starts as its MCP server.
pub struct PermissionServer {
    calls: Receiver<Value>,
    writer: Arc<Mutex<Option<File>>>,
    /// Every request and notification the fake agent sent, in order.
    pub log: Arc<Mutex<Vec<Value>>>,
}

impl PermissionServer {
    /// Starts the server and returns it with the `--mcp-config` text.
    fn start(dir: &Path) -> (Self, String) {
        let requests = dir.join("requests");
        let responses = dir.join("responses");
        for fifo in [&requests, &responses] {
            let status = Command::new("mkfifo").arg(fifo).status().unwrap();
            assert!(status.success(), "mkfifo failed");
        }
        let config = json!({"mcpServers": {"angelia": {
            "command": "sh",
            "args": ["-c", "cat \"$2\" & exec cat > \"$1\"", "relay", requests, responses],
        }}})
        .to_string();

        let (tx, calls) = mpsc::channel();
        let writer = Arc::new(Mutex::new(None::<File>));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (thread_writer, thread_log) = (writer.clone(), log.clone());
        std::thread::spawn(move || {
            let reader = BufReader::new(File::open(&requests).unwrap());
            *thread_writer.lock().unwrap() = Some(File::create(&responses).unwrap());
            let reply = |message: Value| {
                let mut guard = thread_writer.lock().unwrap();
                let file = guard.as_mut().unwrap();
                writeln!(file, "{message}").unwrap();
                file.flush().unwrap();
            };
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let message: Value = serde_json::from_str(&line).unwrap();
                thread_log.lock().unwrap().push(message.clone());
                let id = message.get("id").cloned();
                let result = match message["method"].as_str().unwrap_or_default() {
                    "server/discover" => json!({}),
                    "initialize" => json!({
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "angelia", "version": "0"},
                    }),
                    "tools/list" => json!({"tools": [{
                        "name": "approve",
                        "description": "Answers permission prompts",
                        "inputSchema": {"type": "object"},
                    }]}),
                    "tools/call" => {
                        let _ = tx.send(message);
                        continue;
                    }
                    _ => continue,
                };
                reply(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
        });
        (Self { calls, writer, log }, config)
    }

    /// The next `tools/call` request.
    pub fn next_call(&self) -> Value {
        self.calls
            .recv_timeout(WAIT)
            .expect("no permission prompt arrived")
    }

    /// Answers a call with one text block holding `text`.
    pub fn answer_text(&self, call: &Value, text: &str) {
        let message = json!({
            "jsonrpc": "2.0",
            "id": call["id"],
            "result": {"content": [{"type": "text", "text": text}]},
        });
        let mut guard = self.writer.lock().unwrap();
        let file = guard.as_mut().unwrap();
        writeln!(file, "{message}").unwrap();
        file.flush().unwrap();
    }

    pub fn answer(&self, call: &Value, decision: Value) {
        self.answer_text(call, &decision.to_string());
    }

    pub fn allow(&self, call: &Value) {
        let input = call["params"]["arguments"]["input"].clone();
        self.answer(call, json!({"behavior": "allow", "updatedInput": input}));
    }
}

/// What a finished run left behind.
pub struct Finished {
    pub code: Option<i32>,
    pub lines: Vec<Value>,
    pub stderr: String,
    /// Every message the driver wrote to stdin.
    pub sent: Vec<Value>,
    pub calls: Vec<Value>,
}

/// One running fake agent, driven from the test.
pub struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Receiver<String>,
    pub seen: Vec<Value>,
    pub sent: Vec<Value>,
    pub calls: Vec<Value>,
    pub mcp: Option<PermissionServer>,
    _dir: TempDir,
}

impl Agent {
    pub fn spawn(mut command: Command, dir: TempDir, mcp: Option<PermissionServer>) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, lines) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let (tx, stderr) = mpsc::channel();
        let mut err = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = err.read_to_string(&mut text);
            let _ = tx.send(text);
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            stderr,
            seen: Vec::new(),
            sent: Vec::new(),
            calls: Vec::new(),
            mcp,
            _dir: dir,
        }
    }

    /// Runs a Claude transcript with the daemon's flags and a permission
    /// server. `extra` adds flags such as `--include-partial-messages`.
    pub fn claude(transcript: &Path, extra: &[&str]) -> Self {
        let dir = TempDir::new();
        let (server, config) = PermissionServer::start(&dir.0);
        let mut command = Command::new(BIN);
        command
            .args(["--fake-protocol", "claude", "--fake-transcript"])
            .arg(transcript)
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
            ])
            .args(["--mcp-config", &config, "--strict-mcp-config"])
            .args(["--permission-prompt-tool", PROMPT_TOOL])
            .args(extra);
        Self::spawn(command, dir, Some(server))
    }

    pub fn codex(transcript: &Path) -> Self {
        let dir = TempDir::new();
        let mut command = Command::new(BIN);
        command
            .args(["--fake-protocol", "codex", "--fake-transcript"])
            .arg(transcript)
            .args(["app-server", "--listen", "stdio://"])
            .env("CODEX_HOME", dir.0.join("codex-home"));
        Self::spawn(command, dir, None)
    }

    pub fn send(&mut self, message: Value) {
        self.send_line(&message.to_string());
        self.sent.push(message);
    }

    pub fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is closed");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// Sends a Claude user message with a plain string as content.
    pub fn prompt(&mut self, text: &str) {
        self.send(json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "uuid": uuid::Uuid::now_v7().to_string(),
        }));
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// The next output line, which must arrive within the wait limit.
    pub fn read(&mut self) -> Value {
        let line = self.lines.recv_timeout(WAIT).unwrap_or_else(|_| {
            panic!("no output line arrived after {:#?}", self.seen);
        });
        let value: Value = serde_json::from_str(&line)
            .unwrap_or_else(|err| panic!("stdout line is not JSON ({err}): {line}"));
        self.seen.push(value.clone());
        value
    }

    pub fn read_until(&mut self, done: impl Fn(&Value) -> bool) -> Value {
        loop {
            let value = self.read();
            if done(&value) {
                return value;
            }
        }
    }

    /// The next permission prompt, recorded for the checks.
    pub fn next_call(&mut self) -> Value {
        let call = self.mcp.as_ref().expect("no permission server").next_call();
        self.calls.push(call.clone());
        call
    }

    pub fn server(&self) -> &PermissionServer {
        self.mcp.as_ref().expect("no permission server")
    }

    pub fn signal(&self, name: &str) {
        let status = Command::new("kill")
            .args([&format!("-{name}"), &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -{name} failed");
    }

    /// Reads the remaining output and waits for the process to exit.
    pub fn finish(mut self) -> Finished {
        let deadline = Instant::now() + WAIT;
        // Closing the FIFOs lets the relay exit along with the fake agent.
        self.mcp = None;
        loop {
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => {
                    let value = serde_json::from_str(&line)
                        .unwrap_or_else(|err| panic!("stdout line is not JSON ({err}): {line}"));
                    self.seen.push(value);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    panic!(
                        "the fake agent did not exit, output so far {:#?}",
                        self.seen
                    );
                }
            }
        }
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("the fake agent did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        Finished {
            code: status.code(),
            lines: self.seen,
            stderr: self.stderr.recv_timeout(WAIT).unwrap_or_default(),
            sent: self.sent,
            calls: self.calls,
        }
    }
}

/// The `type` values of every Item kind in `angelia-protocol`.
pub fn item_kinds() -> BTreeSet<String> {
    let schema = schemars::schema_for!(angelia_protocol::session::ItemContent);
    let mut kinds = BTreeSet::new();
    collect_type_consts(schema.as_value(), &mut kinds);
    kinds
}

fn collect_type_consts(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(members) => {
            if let Some(kind) = members
                .get("properties")
                .and_then(|properties| properties.get("type"))
                .and_then(|tag| tag.get("const"))
                .and_then(Value::as_str)
            {
                out.insert(kind.to_owned());
            }
            for (key, member) in members {
                // Item kinds sit at the top of the schema, not in the
                // definitions of the types they hold.
                if key != "$defs" {
                    collect_type_consts(member, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_type_consts(item, out)),
        _ => {}
    }
}

fn kinds(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|kind| (*kind).to_owned()).collect()
}

/// What the checks found in a run.
#[derive(Debug, Default)]
pub struct Report {
    /// The Angelia Item kinds the output maps to, per the mapping sections
    /// at the end of each specification.
    pub kinds: BTreeSet<String>,
    /// Completed turns, as `result` lines or `turn/completed` notifications.
    pub turns: Vec<Value>,
}

pub struct ClaudeFlags {
    pub partial: bool,
    pub replay: bool,
}

const INTERRUPTED: &[&str] = &[
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];

fn text_blocks(line: &Value) -> Vec<&str> {
    line.pointer("/message/content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

/// Checks Claude Code stream-json output and maps it to Item kinds.
pub fn check_claude(run: &Finished, flags: &ClaudeFlags) -> Report {
    let mut report = Report::default();
    if run.sent.iter().any(|message| message["type"] == "user") {
        report.kinds.insert("user_message".into());
    }
    let mut session = None::<String>;
    let mut in_turn = false;
    let mut tool_uses = BTreeMap::<String, Value>::new();
    let mut answered = BTreeSet::<String>::new();
    let mut open_blocks = BTreeMap::<u64, bool>::new();
    let mut stream_message = None::<String>;
    let mut marker_pending = false;

    for line in &run.lines {
        let kind = line["type"]
            .as_str()
            .unwrap_or_else(|| panic!("line without type: {line}"));
        let id = line["session_id"]
            .as_str()
            .unwrap_or_else(|| panic!("line without session_id: {line}"));
        assert!(line["uuid"].is_string(), "line without uuid: {line}");
        match &session {
            None => session = Some(id.to_owned()),
            Some(first) => assert_eq!(first, id, "session_id changed in {line}"),
        }
        let subtype = line["subtype"].as_str();
        if kind == "system" && subtype == Some("init") {
            assert!(!in_turn, "init inside a turn: {line}");
            for member in ["cwd", "model", "tools", "mcp_servers", "permissionMode"] {
                assert!(line.get(member).is_some(), "init without {member}");
            }
            in_turn = true;
            continue;
        }
        assert!(in_turn, "line outside a turn: {line}");
        match kind {
            "system" => assert!(subtype.is_some(), "system line without subtype: {line}"),
            "stream_event" => {
                assert!(
                    flags.partial,
                    "stream_event without --include-partial-messages"
                );
                let event = &line["event"];
                let index = event["index"].as_u64();
                match event["type"].as_str().unwrap() {
                    "message_start" => {
                        stream_message = event["message"]["id"].as_str().map(str::to_owned);
                        open_blocks.clear();
                    }
                    "content_block_start" => {
                        open_blocks.insert(index.unwrap(), false);
                    }
                    "content_block_delta" => {
                        let delta = event["delta"]["type"].as_str().unwrap();
                        assert!(
                            [
                                "text_delta",
                                "thinking_delta",
                                "signature_delta",
                                "input_json_delta"
                            ]
                            .contains(&delta),
                            "unknown delta {delta}"
                        );
                        assert_eq!(
                            open_blocks.get(&index.unwrap()),
                            Some(&false),
                            "delta outside its block: {line}"
                        );
                    }
                    "content_block_stop" => {
                        let complete = open_blocks.remove(&index.unwrap());
                        assert_eq!(
                            complete,
                            Some(true),
                            "block stopped before its assistant line: {line}"
                        );
                    }
                    "message_delta" => assert!(event["delta"]["stop_reason"].is_string()),
                    "message_stop" => stream_message = None,
                    other => panic!("unknown stream event {other}"),
                }
            }
            "assistant" => {
                let message = &line["message"];
                assert_eq!(message["role"], "assistant");
                assert_eq!(message["type"], "message");
                assert!(message["id"].is_string() && line.get("parent_tool_use_id").is_some());
                let content = message["content"].as_array().unwrap();
                assert_eq!(content.len(), 1, "one block per assistant line: {line}");
                if let Some(streaming) = &stream_message {
                    assert_eq!(message["id"].as_str(), Some(streaming.as_str()));
                    if let Some(last) = open_blocks.values_mut().last() {
                        *last = true;
                    }
                }
                let block = &content[0];
                let synthetic = message["model"] == "<synthetic>";
                if synthetic {
                    assert_eq!(
                        line["is_api_error_message"], true,
                        "synthetic line without the error marker"
                    );
                }
                match block["type"].as_str().unwrap() {
                    "text" if !synthetic => {
                        report.kinds.insert("agent_message".into());
                    }
                    "text" => {}
                    "thinking" => {
                        assert!(block["thinking"].is_string() && block["signature"].is_string());
                        report.kinds.insert("thinking".into());
                    }
                    "tool_use" => {
                        let id = block["id"].as_str().unwrap().to_owned();
                        assert!(block["input"].is_object());
                        let name = block["name"].as_str().unwrap();
                        let item = match name {
                            "Write" | "Edit" | "NotebookEdit" => Some("diff"),
                            "TodoWrite" | "TaskCreate" | "TaskUpdate" => Some("todo_list"),
                            "AskUserQuestion" => None,
                            _ => Some("tool_call"),
                        };
                        if let Some(item) = item {
                            report.kinds.insert(item.into());
                        }
                        assert!(
                            tool_uses.insert(id, block.clone()).is_none(),
                            "repeated tool_use id"
                        );
                    }
                    other => panic!("unknown block {other}"),
                }
            }
            "user" => {
                if line["isReplay"] == true {
                    assert!(flags.replay, "replay without --replay-user-messages");
                    continue;
                }
                let texts = text_blocks(line);
                if texts.iter().any(|text| INTERRUPTED.contains(text)) {
                    marker_pending = true;
                    continue;
                }
                let blocks = line["message"]["content"].as_array().unwrap();
                let meta = line["tool_result_meta"]
                    .as_array()
                    .expect("tool result without tool_result_meta");
                assert!(
                    line.get("tool_use_result").is_some(),
                    "tool result without tool_use_result"
                );
                for block in blocks {
                    assert_eq!(block["type"], "tool_result");
                    let id = block["tool_use_id"].as_str().unwrap();
                    let call = tool_uses
                        .get(id)
                        .unwrap_or_else(|| panic!("result for an unknown call {id}"));
                    assert!(answered.insert(id.to_owned()), "second result for {id}");
                    assert!(
                        meta.iter().any(|entry| entry["id"] == id),
                        "no meta for {id}"
                    );
                    let accepted = meta
                        .iter()
                        .find(|entry| entry["id"] == id)
                        .is_some_and(|entry| entry["permission_decision"]["decision"] == "accept");
                    if call["name"] == "Bash" && block["is_error"] == true && accepted {
                        let text = block["content"].as_str().unwrap();
                        let code = text
                            .strip_prefix("Exit code ")
                            .and_then(|rest| rest.split_once('\n'))
                            .map(|(code, _)| code);
                        assert!(
                            code.is_some_and(|code| code
                                .parse::<i32>()
                                .is_ok_and(|code| code != 0))
                        );
                        assert!(
                            line["tool_use_result"]
                                .as_str()
                                .unwrap()
                                .starts_with("Error: Exit code")
                        );
                    }
                }
            }
            "result" => {
                let subtype = subtype.unwrap();
                assert!(
                    [
                        "success",
                        "error_during_execution",
                        "error_max_turns",
                        "error_max_budget_usd"
                    ]
                    .contains(&subtype),
                    "unknown result subtype {subtype}"
                );
                assert!(line["is_error"].is_boolean() && line["terminal_reason"].is_string());
                if subtype != "success" {
                    assert!(line["result"].is_null() && line["errors"].is_array());
                }
                if marker_pending {
                    assert_eq!(
                        line["is_error"], true,
                        "an interruption must end in an error result"
                    );
                }
                assert!(
                    line["usage"]["input_tokens"].is_u64()
                        && line["usage"]["output_tokens"].is_u64()
                );
                assert!(line["modelUsage"].is_object() && line["permission_denials"].is_array());
                assert!(open_blocks.is_empty() || line["terminal_reason"] == "aborted_streaming");
                report.turns.push(line.clone());
                in_turn = false;
                marker_pending = false;
                open_blocks.clear();
                stream_message = None;
            }
            other => panic!("unknown line type {other}"),
        }
    }

    for call in &run.calls {
        assert_eq!(call["jsonrpc"], "2.0");
        assert_eq!(call["method"], "tools/call");
        assert_eq!(call["params"]["name"], "approve");
        let arguments = &call["params"]["arguments"];
        let id = arguments["tool_use_id"].as_str().unwrap();
        assert_eq!(call["params"]["_meta"]["claudecode/toolUseId"], id);
        let tool_use = tool_uses
            .get(id)
            .unwrap_or_else(|| panic!("prompt for an unknown call {id}"));
        assert_eq!(arguments["tool_name"], tool_use["name"]);
        assert_eq!(arguments["input"], tool_use["input"]);
        let kind = if arguments["tool_name"] == "AskUserQuestion" {
            "ask_form"
        } else {
            "approval"
        };
        report.kinds.insert(kind.into());
    }
    report
}

/// Server requests the fake agent may send under the Codex specification.
const CODEX_REQUESTS: &[&str] = &[
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/tool/requestUserInput",
];

const CODEX_DELTAS: &[&str] = &[
    "item/agentMessage/delta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
    "item/reasoning/textDelta",
    "item/commandExecution/outputDelta",
    "item/fileChange/patchUpdated",
    "item/mcpToolCall/progress",
];

/// Checks Codex App Server output and maps it to Item kinds.
pub fn check_codex(run: &Finished) -> Report {
    let mut report = Report::default();
    let requests: BTreeMap<String, &Value> = run
        .sent
        .iter()
        .filter(|message| message.get("method").is_some() && message.get("id").is_some())
        .map(|message| (message["id"].to_string(), message))
        .collect();
    let answers: BTreeSet<String> = run
        .sent
        .iter()
        .filter(|message| message.get("method").is_none())
        .map(|message| message["id"].to_string())
        .collect();
    let mut responded = BTreeSet::new();
    let mut server_requests = BTreeSet::new();
    let mut open_turn = None::<String>;
    let mut open_items = BTreeMap::<String, String>::new();
    let mut interrupted = false;

    for line in &run.lines {
        assert!(
            line.get("jsonrpc").is_none(),
            "Codex lines carry no jsonrpc member: {line}"
        );
        let method = line["method"].as_str();
        let id = line.get("id");
        match (method, id) {
            (None, Some(id)) => {
                let key = id.to_string();
                assert!(
                    requests.contains_key(&key),
                    "response to an unknown request {line}"
                );
                assert!(responded.insert(key.clone()), "second response to {key}");
                assert!(
                    line.get("result").is_some() ^ line.get("error").is_some(),
                    "{line}"
                );
                if let Some(error) = line.get("error") {
                    assert!(error["code"].is_i64() && error["message"].is_string());
                }
                if requests[&key]["method"] == "turn/interrupt" {
                    interrupted = true;
                }
            }
            (Some(method), Some(id)) => {
                assert!(
                    CODEX_REQUESTS.contains(&method),
                    "unknown server request {method}"
                );
                assert!(
                    server_requests.insert(id.to_string()),
                    "repeated server request id"
                );
                let params = &line["params"];
                assert_eq!(
                    params["turnId"].as_str(),
                    open_turn.as_deref(),
                    "request outside its turn"
                );
                assert!(params["threadId"].is_string() && params["itemId"].is_string());
                let kind = if method == "item/tool/requestUserInput" {
                    let questions = params["questions"].as_array().unwrap();
                    assert!((1..=3).contains(&questions.len()));
                    for question in questions {
                        assert!(question["id"].is_string() && question["question"].is_string());
                        assert!(
                            question["isOther"].is_boolean() && question["isSecret"].is_boolean()
                        );
                    }
                    "ask_form"
                } else {
                    "approval"
                };
                report.kinds.insert(kind.into());
            }
            (Some(method), None) => {
                assert!(
                    line["emittedAtMs"].is_u64(),
                    "notification without emittedAtMs: {line}"
                );
                let params = &line["params"];
                match method {
                    "turn/started" => {
                        assert!(open_turn.is_none(), "turn started inside a turn");
                        assert_eq!(params["turn"]["status"], "inProgress");
                        assert_eq!(params["turn"]["items"], json!([]));
                        open_turn = params["turn"]["id"].as_str().map(str::to_owned);
                        interrupted = false;
                    }
                    "turn/completed" => {
                        let turn = &params["turn"];
                        assert_eq!(
                            turn["id"].as_str(),
                            open_turn.as_deref(),
                            "completed an unknown turn"
                        );
                        let status = turn["status"].as_str().unwrap();
                        assert!(["completed", "interrupted", "failed"].contains(&status));
                        if status == "failed" {
                            assert!(turn["error"]["message"].is_string());
                        }
                        if interrupted {
                            assert_eq!(
                                status, "interrupted",
                                "turn/interrupt must end the turn as interrupted"
                            );
                        }
                        assert!(open_items.is_empty(), "items left open: {open_items:?}");
                        report.turns.push(turn.clone());
                        open_turn = None;
                    }
                    "item/started" | "item/completed" => {
                        assert_eq!(
                            params["turnId"].as_str(),
                            open_turn.as_deref(),
                            "item outside its turn"
                        );
                        let item = &params["item"];
                        let item_id = item["id"].as_str().unwrap().to_owned();
                        let kind = item["type"].as_str().unwrap().to_owned();
                        if method == "item/started" {
                            assert!(params["startedAtMs"].is_u64());
                            assert!(
                                open_items.insert(item_id, kind.clone()).is_none(),
                                "item started twice"
                            );
                        } else {
                            assert!(params["completedAtMs"].is_u64());
                            assert_eq!(
                                open_items.remove(&item_id),
                                Some(kind.clone()),
                                "item not open"
                            );
                        }
                        let status = item["status"].as_str();
                        let mapped = match kind.as_str() {
                            "userMessage" => {
                                assert!(item["content"].is_array());
                                "user_message"
                            }
                            "agentMessage" | "plan" => {
                                assert!(item["text"].is_string());
                                "agent_message"
                            }
                            "reasoning" => "thinking",
                            "commandExecution" => {
                                assert!(
                                    item["command"].is_string()
                                        && item["commandActions"].is_array()
                                );
                                assert!(
                                    ["inProgress", "completed", "failed", "declined"]
                                        .contains(&status.unwrap())
                                );
                                "tool_call"
                            }
                            "fileChange" => {
                                for change in item["changes"].as_array().unwrap() {
                                    assert!(
                                        change["path"].is_string() && change["diff"].is_string()
                                    );
                                    let kind = change["kind"]["type"].as_str().unwrap();
                                    assert!(["add", "delete", "update"].contains(&kind));
                                }
                                assert!(
                                    ["inProgress", "completed", "failed", "declined"]
                                        .contains(&status.unwrap())
                                );
                                "diff"
                            }
                            _ => "tool_call",
                        };
                        report.kinds.insert(mapped.into());
                    }
                    delta if CODEX_DELTAS.contains(&delta) => {
                        let item_id = params["itemId"].as_str().unwrap();
                        assert!(
                            open_items.contains_key(item_id),
                            "delta for an item that is not open"
                        );
                    }
                    "serverRequest/resolved" => {
                        let request = params["requestId"].to_string();
                        assert!(
                            server_requests.contains(&request),
                            "resolved an unknown request"
                        );
                        assert!(
                            answers.contains(&request) || interrupted,
                            "resolved a request with no answer"
                        );
                    }
                    "turn/plan/updated" => {
                        for step in params["plan"].as_array().unwrap() {
                            assert!(step["step"].is_string());
                            assert!(
                                ["pending", "inProgress", "completed"]
                                    .contains(&step["status"].as_str().unwrap())
                            );
                        }
                        report.kinds.insert("todo_list".into());
                    }
                    "turn/diff/updated" => assert!(params["diff"].is_string()),
                    "thread/tokenUsage/updated" => {
                        for part in ["last", "total"] {
                            for field in [
                                "inputTokens",
                                "cachedInputTokens",
                                "outputTokens",
                                "reasoningOutputTokens",
                                "totalTokens",
                            ] {
                                assert!(
                                    params["tokenUsage"][part][field].is_u64(),
                                    "{part}.{field} missing"
                                );
                            }
                        }
                    }
                    "error" => {
                        assert!(
                            params["willRetry"].is_boolean()
                                && params["error"]["message"].is_string()
                        );
                    }
                    _ => {}
                }
            }
            (None, None) => panic!("neither a request, a response nor a notification: {line}"),
        }
    }
    assert!(open_turn.is_none(), "a turn was left open");
    report
}

/// Starts a Codex session and a turn, and returns the turn/start response.
pub fn codex_turn(agent: &mut Agent, prompt: &str) -> Value {
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}}}));
    agent.read_until(|line| line["id"] == 1);
    agent.send(json!({"method": "initialized"}));
    agent.send(json!({"id": 2, "method": "thread/start", "params": {"approvalPolicy": "on-request", "approvalsReviewer": "user"}}));
    let started = agent.read_until(|line| line["id"] == 2);
    let thread = started["result"]["thread"]["id"].clone();
    agent.send(json!({"id": 3, "method": "turn/start", "params": {"threadId": thread, "input": [{"type": "text", "text": prompt}]}}));
    let response = agent.read_until(|line| line["id"] == 3);
    agent.read_until(|line| line["method"] == "turn/started");
    response
}

pub fn kinds_of(list: &[&str]) -> BTreeSet<String> {
    kinds(list)
}
