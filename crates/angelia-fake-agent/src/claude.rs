//! Claude Code print mode with stream-json on both sides.
//!
//! The daemon writes user messages to stdin and reads output lines from
//! stdout. Permission prompts leave through a different channel. The binary
//! is an MCP client of the server that `--mcp-config` names, and it calls the
//! tool that `--permission-prompt-tool` names, so the fake agent starts that
//! server and plays the client side. SIGINT interrupts a turn and SIGTERM
//! ends the process with status 143.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::Failure;
use crate::inbox::{Event, Source, spawn_lines};
use crate::run::{Answer, Received, Session, Wire};
use crate::template::Vars;

/// How long the MCP handshake may take before the server counts as failed.
const MCP_STARTUP: Duration = Duration::from_secs(30);

/// The MCP protocol version and client identity sent in `initialize`.
const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
const CLIENT_NAME: &str = "claude-code";
const CLIENT_VERSION: &str = "2.1.356";

pub struct Claude {
    partial: bool,
    replay: bool,
    session_id: String,
    prompt_tool: Option<String>,
    mcp: Option<McpClient>,
}

#[derive(Default)]
struct Args {
    print: bool,
    verbose: bool,
    input_format: Option<String>,
    output_format: Option<String>,
    mcp_config: Vec<String>,
    prompt_tool: Option<String>,
    partial: bool,
    replay: bool,
    model: Option<String>,
    permission_mode: Option<String>,
    effort: Option<String>,
    session_id: Option<String>,
}

/// Flags that take a value and that the fake agent accepts and ignores.
const IGNORED_VALUE_FLAGS: &[&str] = &[
    "--permission-prompts",
    "--tools",
    "--allowedTools",
    "--disallowedTools",
];

/// Flags without a value that the fake agent accepts and ignores.
const IGNORED_FLAGS: &[&str] = &["--strict-mcp-config", "--bare"];

fn parse_args(args: &[OsString]) -> Result<Args, Failure> {
    let args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut parsed = Args::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| rest.next().cloned())
                .ok_or_else(|| Failure::Setup(format!("{name} needs a value")))
        };
        match name {
            "-p" | "--print" => parsed.print = true,
            "--verbose" => parsed.verbose = true,
            "--include-partial-messages" => parsed.partial = true,
            "--replay-user-messages" => parsed.replay = true,
            "--input-format" => parsed.input_format = Some(value()?),
            "--output-format" => parsed.output_format = Some(value()?),
            "--mcp-config" => parsed.mcp_config.push(value()?),
            "--permission-prompt-tool" => parsed.prompt_tool = Some(value()?),
            "--model" => parsed.model = Some(value()?),
            "--permission-mode" => parsed.permission_mode = Some(value()?),
            "--effort" => parsed.effort = Some(value()?),
            "--session-id" | "--resume" => parsed.session_id = Some(value()?),
            flag if IGNORED_FLAGS.contains(&flag) => {}
            flag if IGNORED_VALUE_FLAGS.contains(&flag) => {
                value()?;
            }
            other => return Err(Failure::Setup(format!("unsupported option `{other}`"))),
        }
    }

    let stream_out = parsed.output_format.as_deref() == Some("stream-json");
    if parsed.print && stream_out && !parsed.verbose {
        return Err(Failure::Vendor {
            code: 1,
            message: "Error: --output-format stream-json in print mode requires --verbose".into(),
        });
    }
    if !parsed.print || !stream_out || parsed.input_format.as_deref() != Some("stream-json") {
        return Err(Failure::Setup(
            "the fake agent runs only as `claude -p --input-format stream-json --output-format stream-json --verbose`".into(),
        ));
    }
    Ok(parsed)
}

impl Claude {
    pub fn start(args: &[OsString], s: &mut Session) -> Result<Self, Failure> {
        let args = parse_args(args)?;
        if let Some(model) = &args.model {
            s.vars.set("model", model.clone().into());
        }
        // The `init` line of the pinned binary reports `manual` as
        // `default`, and every other mode by its own name.
        if let Some(mode) = &args.permission_mode {
            let reported = if mode == "manual" {
                "default"
            } else {
                mode.as_str()
            };
            s.vars.set("permission_mode", reported.into());
        }
        // The `init` line reports no effort, so only a transcript that asks
        // for it shows the flag.
        if let Some(effort) = &args.effort {
            s.vars.set("effort", effort.clone().into());
        }
        let session_id = match (&args.session_id, s.vars.get("session_id")) {
            (Some(id), _) => id.clone(),
            (None, Some(Value::String(id))) => id.clone(),
            _ => uuid::Uuid::now_v7().to_string(),
        };
        s.vars.set("session_id", session_id.clone().into());

        let tx = s.inbox.sender();
        let mut signals = Signals::new([SIGINT, SIGTERM])
            .map_err(|err| Failure::Setup(format!("cannot handle signals: {err}")))?;
        std::thread::spawn(move || {
            for signal in signals.forever() {
                if signal == SIGTERM {
                    std::process::exit(143);
                }
                if tx.send(Event::Interrupt).is_err() {
                    return;
                }
            }
        });

        let mcp = match &args.prompt_tool {
            Some(tool) => connect(&args.mcp_config, tool, s)?,
            None => None,
        };
        Ok(Self {
            partial: args.partial,
            replay: args.replay,
            session_id,
            prompt_tool: args.prompt_tool,
            mcp,
        })
    }
}

/// One server entry of `--mcp-config`.
#[derive(serde::Deserialize)]
struct ServerConfig {
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
struct McpConfig {
    #[serde(rename = "mcpServers", default)]
    servers: BTreeMap<String, ServerConfig>,
}

/// Starts the server that owns `tool` and runs the MCP handshake. A server
/// that is missing, fails to start or does not offer the tool yields `None`,
/// and the first prompt then fails as the vendor binary does.
fn connect(configs: &[String], tool: &str, s: &mut Session) -> Result<Option<McpClient>, Failure> {
    let mut servers = BTreeMap::new();
    for config in configs {
        let text = if config.trim_start().starts_with('{') {
            config.clone()
        } else {
            std::fs::read_to_string(config).map_err(|err| {
                Failure::Setup(format!("cannot read --mcp-config {config}: {err}"))
            })?
        };
        let parsed: McpConfig = serde_json::from_str(&text)
            .map_err(|err| Failure::Setup(format!("--mcp-config is not valid: {err}")))?;
        servers.extend(parsed.servers);
    }
    let Some((name, server)) = servers
        .into_iter()
        .find(|(name, _)| tool.starts_with(&format!("mcp__{name}__")))
    else {
        return Ok(None);
    };
    if server.kind.as_deref().is_some_and(|kind| kind != "stdio") {
        return Err(Failure::Setup(format!(
            "MCP server `{name}` is not a stdio server, and the fake agent starts only stdio servers"
        )));
    }
    let command = server
        .command
        .ok_or_else(|| Failure::Setup(format!("MCP server `{name}` has no command")))?;
    let Ok(mut child) = Command::new(&command)
        .args(&server.args)
        .envs(&server.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // The server's stderr must not hold the driver's stderr pipe open
        // after the fake agent exits.
        .stderr(Stdio::null())
        .spawn()
    else {
        return Ok(None);
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Ok(None);
    };
    spawn_lines(
        stdout,
        s.inbox.sender(),
        |line| match serde_json::from_str(&line) {
            Ok(message) => Event::Mcp(message),
            Err(_) => Event::Mcp(Value::Null),
        },
        || Event::McpClosed,
    );
    let mut client = McpClient {
        _child: child,
        stdin,
        tool: tool[format!("mcp__{name}__").len()..].to_owned(),
        next_id: 0,
        last: Value::Null,
    };

    let deadline = Some(Instant::now() + MCP_STARTUP);
    // A discovery error is no reason to stop, so only a missing reply is.
    if client.call(s, "server/discover", None, deadline, false)? != Waited::Response {
        return Ok(None);
    }
    let initialize = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {"roots": {}, "elicitation": {}},
        "clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
    });
    if client.call(s, "initialize", Some(initialize), deadline, false)? != Waited::Response
        || client.last.get("result").is_none()
    {
        return Ok(None);
    }
    client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
    if client.call(s, "tools/list", Some(json!({})), deadline, false)? != Waited::Response {
        return Ok(None);
    }
    let offered = client
        .last
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools
                .iter()
                .any(|entry| entry.get("name").and_then(Value::as_str) == Some(&client.tool))
        });
    Ok(offered.then_some(client))
}

struct McpClient {
    /// Kept so the server lives as long as the fake agent. It sees end of
    /// file on stdin when the fake agent exits.
    _child: Child,
    stdin: ChildStdin,
    tool: String,
    next_id: u64,
    last: Value,
}

#[derive(PartialEq, Eq)]
enum Waited {
    Response,
    Interrupt,
    Timeout,
}

impl McpClient {
    fn send(&mut self, message: &Value) -> Result<(), Failure> {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|err| Failure::Mismatch(format!("cannot write to the MCP server: {err}")))
    }

    /// Sends a request and waits for its response, which lands in `last`.
    /// With `interruptible` set, SIGINT also ends the wait.
    fn call(
        &mut self,
        s: &mut Session,
        method: &str,
        params: Option<Value>,
        deadline: Option<Instant>,
        interruptible: bool,
    ) -> Result<Waited, Failure> {
        self.next_id += 1;
        let id = Value::String(self.next_id.to_string());
        let mut request = Map::new();
        request.insert("jsonrpc".into(), "2.0".into());
        request.insert("id".into(), id.clone());
        request.insert("method".into(), method.into());
        if let Some(params) = params {
            request.insert("params".into(), params);
        }
        self.send(&Value::Object(request))?;

        let sources: &[Source] = if interruptible {
            &[Source::Mcp, Source::Signal]
        } else {
            &[Source::Mcp]
        };
        loop {
            let message = match s.inbox.next(sources, deadline) {
                None => return Ok(Waited::Timeout),
                Some(Event::Interrupt) => return Ok(Waited::Interrupt),
                Some(Event::Mcp(message)) => message,
                Some(_) => {
                    return Err(Failure::Mismatch(format!(
                        "the MCP server closed while `{method}` was pending"
                    )));
                }
            };
            let method_of = message.get("method").and_then(Value::as_str);
            match (method_of, message.get("id")) {
                (None, Some(reply_id)) if *reply_id == id => {
                    self.last = message;
                    return Ok(Waited::Response);
                }
                (Some("ping"), Some(ping_id)) => {
                    let pong = json!({"jsonrpc": "2.0", "id": ping_id, "result": {}});
                    self.send(&pong)?;
                }
                (Some(_), Some(other_id)) => {
                    let refusal = json!({
                        "jsonrpc": "2.0",
                        "id": other_id,
                        "error": {"code": -32601, "message": "Method not found"},
                    });
                    self.send(&refusal)?;
                }
                // Notifications, stale responses and lines that are not JSON.
                _ => {}
            }
        }
    }
}

/// Reads the decision object out of a `tools/call` response. The result
/// must be one text block holding a JSON object and no structured content.
fn decision(response: &Value) -> Option<Value> {
    let result = response.get("result")?;
    if result.get("structuredContent").is_some() || result.get("isError") == Some(&json!(true)) {
        return None;
    }
    let [block] = result.get("content")?.as_array()?.as_slice() else {
        return None;
    };
    if block.get("type")?.as_str()? != "text" {
        return None;
    }
    let decision: Value = serde_json::from_str(block.get("text")?.as_str()?).ok()?;
    decision.is_object().then_some(decision)
}

fn outcome_of(decision: &Value) -> &'static str {
    match decision.get("behavior").and_then(Value::as_str) {
        Some("allow") => "allow",
        Some("deny") if decision.get("interrupt") == Some(&json!(true)) => "deny_interrupt",
        Some("deny") => "deny",
        _ => "invalid",
    }
}

impl Wire for Claude {
    fn outgoing(&mut self, mut line: Value) -> Option<Value> {
        let kind = line.get("type").and_then(Value::as_str);
        if kind == Some("stream_event") && !self.partial {
            return None;
        }
        if kind == Some("user") && line.get("isReplay") == Some(&json!(true)) && !self.replay {
            return None;
        }
        if kind.is_some()
            && let Some(members) = line.as_object_mut()
        {
            members
                .entry("session_id")
                .or_insert_with(|| self.session_id.clone().into());
            members
                .entry("uuid")
                .or_insert_with(|| uuid::Uuid::now_v7().to_string().into());
        }
        Some(line)
    }

    fn incoming(
        &mut self,
        s: &mut Session,
        deadline: Option<Instant>,
    ) -> Result<Received, Failure> {
        loop {
            let line = match s.inbox.next(&[Source::Stdin, Source::Signal], deadline) {
                None => return Ok(Received::Timeout),
                Some(Event::Line(line)) => line,
                Some(Event::Interrupt) => return Ok(Received::Interrupt),
                Some(_) => return Ok(Received::Eof),
            };
            let message: Value = serde_json::from_str(&line).map_err(|err| Failure::Vendor {
                code: 1,
                message: format!("Error parsing streaming input line: {err}"),
            })?;
            // Only user messages are read. Other types are skipped silently.
            if message.get("type").and_then(Value::as_str) != Some("user") {
                continue;
            }
            let role = message.pointer("/message/role").and_then(Value::as_str);
            if role != Some("user") {
                return Err(Failure::Vendor {
                    code: 1,
                    message: format!(
                        "Error: expected a message with role user, got {}",
                        role.unwrap_or("none")
                    ),
                });
            }
            return Ok(Received::Message(message));
        }
    }

    fn prompt_text(&self, message: &Value) -> Option<String> {
        match message.pointer("/message/content")? {
            Value::String(text) => Some(text.clone()),
            Value::Array(blocks) => Some(
                blocks
                    .iter()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect(),
            ),
            _ => None,
        }
    }

    fn expected(&mut self, message: &Value, vars: &mut Vars) {
        let uuid = message
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        vars.set("input_uuid", uuid.into());
    }

    fn request(
        &mut self,
        s: &mut Session,
        arguments: Value,
        deadline: Option<Instant>,
    ) -> Result<Answer, Failure> {
        let tool_name = self.prompt_tool.clone().unwrap_or_default();
        let Some(mcp) = self.mcp.as_mut() else {
            return Err(Failure::Vendor {
                code: 1,
                message: format!(
                    "Error: MCP tool {tool_name} (passed via --permission-prompt-tool) not found"
                ),
            });
        };
        let tool_use_id = arguments.get("tool_use_id").cloned().unwrap_or(Value::Null);
        let progress = mcp.next_id + 1;
        let params = json!({
            "name": mcp.tool,
            "arguments": arguments,
            "_meta": {"claudecode/toolUseId": tool_use_id, "progressToken": progress},
        });
        Ok(
            match mcp.call(s, "tools/call", Some(params), deadline, true)? {
                Waited::Timeout => Answer {
                    outcome: "timeout",
                    reply: None,
                },
                Waited::Interrupt => Answer {
                    outcome: "interrupt",
                    reply: None,
                },
                Waited::Response => match decision(&mcp.last) {
                    Some(decision) => Answer {
                        outcome: outcome_of(&decision),
                        reply: Some(decision),
                    },
                    None => Answer {
                        outcome: "invalid",
                        reply: Some(mcp.last.clone()),
                    },
                },
            },
        )
    }

    fn signal(&mut self, s: &mut Session) -> Result<(), Failure> {
        s.inbox.next(&[Source::Signal], None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Args, Failure> {
        parse_args(&list.iter().map(OsString::from).collect::<Vec<_>>())
    }

    const BASE: &[&str] = &[
        "-p",
        "--input-format",
        "stream-json",
        "--output-format=stream-json",
    ];

    #[test]
    fn verbose_is_required() {
        match args(BASE) {
            Err(Failure::Vendor { code: 1, message }) => assert!(message.contains("--verbose")),
            other => panic!("expected the vendor error, got {:?}", other.err()),
        }
    }

    #[test]
    fn reads_the_daemon_flags() {
        let mut list = BASE.to_vec();
        list.extend([
            "--verbose",
            "--include-partial-messages",
            "--mcp-config",
            "{}",
            "--permission-prompt-tool",
            "mcp__angelia__approve",
            "--strict-mcp-config",
            "--allowedTools",
            "TodoWrite",
            "--resume",
            "abc",
            "--permission-mode",
            "plan",
            "--model=claude-sonnet-5-6",
            "--effort=max",
            "--disallowedTools=Write,Edit",
        ]);
        let parsed = args(&list).unwrap();
        assert!(parsed.partial && !parsed.replay);
        assert_eq!(parsed.mcp_config, ["{}"]);
        assert_eq!(parsed.session_id.as_deref(), Some("abc"));
        assert_eq!(parsed.permission_mode.as_deref(), Some("plan"));
        assert_eq!(parsed.model.as_deref(), Some("claude-sonnet-5-6"));
        assert_eq!(parsed.effort.as_deref(), Some("max"));
        assert!(args(&["-p", "--verbose", "--unknown"]).is_err());
    }

    #[test]
    fn reads_decisions() {
        let reply = |text: &str| json!({"result": {"content": [{"type": "text", "text": text}]}});
        let outcome = |text: &str| decision(&reply(text)).map(|d| outcome_of(&d));
        assert_eq!(
            outcome(r#"{"behavior":"allow","updatedInput":{}}"#),
            Some("allow")
        );
        assert_eq!(
            outcome(r#"{"behavior":"deny","message":"no"}"#),
            Some("deny")
        );
        assert_eq!(
            outcome(r#"{"behavior":"deny","message":"no","interrupt":true}"#),
            Some("deny_interrupt")
        );
        assert_eq!(outcome(r#"{"behavior":"perhaps"}"#), Some("invalid"));
        assert_eq!(outcome("yes"), None);
    }
}
