//! The Codex App Server over stdio, as `codex app-server` speaks it.
//!
//! Messages are JSON-RPC 2.0 lines without the `jsonrpc` member. The fake
//! agent itself answers the requests that the server refuses before any
//! transcript logic runs: requests before `initialize`, a second
//! `initialize` and unknown methods. Lines that are not JSON are logged to
//! stderr and skipped. Everything else reaches the transcript.

use std::ffi::OsString;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::Failure;
use crate::inbox::{Event, Source};
use crate::run::{Answer, Received, Session, Wire};

/// The client methods the fake agent accepts. Any other request gets the
/// unknown method error.
const METHODS: &[&str] = &[
    "initialize",
    "thread/start",
    "thread/resume",
    "thread/fork",
    "thread/read",
    "thread/unsubscribe",
    "turn/start",
    "turn/steer",
    "turn/interrupt",
    "model/list",
];

/// The JSON-RPC error code the server uses for every refused request.
const INVALID_REQUEST: i64 = -32600;

pub struct Codex {
    initialized: bool,
    next_request: u64,
}

impl Codex {
    pub fn start(args: &[OsString], s: &mut Session) -> Result<Self, Failure> {
        parse_args(args)?;
        let home = std::env::var("CODEX_HOME")
            .unwrap_or_else(|_| format!("{}/.codex", std::env::var("HOME").unwrap_or_default()));
        s.vars.set("codex_home", home.into());
        s.vars.set("platform_os", std::env::consts::OS.into());
        Ok(Self {
            initialized: false,
            next_request: 0,
        })
    }

    fn refuse(&self, s: &Session, id: &Value, message: String) -> Result<(), Failure> {
        s.out.line(&json!({
            "id": id,
            "error": {"code": INVALID_REQUEST, "message": message},
        }))
    }
}

fn parse_args(args: &[OsString]) -> Result<(), Failure> {
    let args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut rest = args.iter();
    if rest.next().map(String::as_str) != Some("app-server") {
        return Err(Failure::Setup(
            "the fake agent runs only as `codex app-server`".into(),
        ));
    }
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        match name {
            "--stdio" => {}
            "--listen" => {
                let value = inline
                    .or_else(|| rest.next().cloned())
                    .ok_or_else(|| Failure::Setup("--listen needs a value".into()))?;
                if value != "stdio://" {
                    return Err(Failure::Setup(format!(
                        "the fake agent listens only on stdio://, not {value}"
                    )));
                }
            }
            other => {
                return Err(Failure::Setup(format!("unsupported option `{other}`")));
            }
        }
    }
    Ok(())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

impl Wire for Codex {
    fn outgoing(&mut self, mut line: Value) -> Option<Value> {
        if let Some(members) = line.as_object_mut()
            && members.contains_key("method")
            && !members.contains_key("id")
        {
            members
                .entry("emittedAtMs")
                .or_insert_with(|| now_ms().into());
        }
        Some(line)
    }

    fn incoming(
        &mut self,
        s: &mut Session,
        deadline: Option<Instant>,
    ) -> Result<Received, Failure> {
        loop {
            let line = match s.inbox.next(&[Source::Stdin], deadline) {
                None => return Ok(Received::Timeout),
                Some(Event::Line(line)) => line,
                Some(_) => return Ok(Received::Eof),
            };
            let message: Value = match serde_json::from_str(&line) {
                Ok(message) => message,
                Err(err) => {
                    eprintln!("failed to deserialize JSON-RPC message: {err}");
                    continue;
                }
            };
            let method = message.get("method").and_then(Value::as_str);
            if let (Some(method), Some(id)) = (method, message.get("id")) {
                if method == "initialize" {
                    if self.initialized {
                        self.refuse(s, id, "Already initialized".into())?;
                        continue;
                    }
                    self.initialized = true;
                } else if !self.initialized {
                    self.refuse(s, id, "Not initialized".into())?;
                    continue;
                } else if !METHODS.contains(&method) {
                    let expected = METHODS
                        .iter()
                        .map(|method| format!("`{method}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.refuse(
                        s,
                        id,
                        format!("unknown variant `{method}`, expected one of {expected}"),
                    )?;
                    continue;
                }
            }
            return Ok(Received::Message(message));
        }
    }

    fn prompt_text(&self, message: &Value) -> Option<String> {
        let input = message.pointer("/params/input")?.as_array()?;
        Some(
            input
                .iter()
                .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|entry| entry.get("text").and_then(Value::as_str))
                .collect(),
        )
    }

    fn request(
        &mut self,
        s: &mut Session,
        mut message: Value,
        deadline: Option<Instant>,
    ) -> Result<Answer, Failure> {
        let id = Value::from(self.next_request);
        self.next_request += 1;
        if let Some(members) = message.as_object_mut() {
            members.insert("id".into(), id.clone());
        }
        s.vars.set("request_id", id.clone());
        s.out.line(&message)?;

        let reply = match self.incoming(s, deadline)? {
            Received::Message(reply) => reply,
            Received::Timeout => {
                return Ok(Answer {
                    outcome: "timeout",
                    reply: None,
                });
            }
            Received::Eof | Received::Interrupt => {
                return Err(Failure::Mismatch(format!(
                    "the driver closed stdin while request {id} was pending"
                )));
            }
        };
        let method = reply.get("method").and_then(Value::as_str);
        let outcome = match method {
            None if reply.get("id") == Some(&id) => {
                if reply.get("error").is_some() {
                    "error"
                } else {
                    decision_outcome(reply.pointer("/result/decision"))
                        .ok_or_else(|| Failure::Mismatch(format!("unknown decision in {reply}")))?
                }
            }
            Some("turn/interrupt") if reply.get("id").is_some() => "interrupt",
            _ => {
                return Err(Failure::Mismatch(format!(
                    "while request {id} was pending, the driver sent {reply}"
                )));
            }
        };
        Ok(Answer {
            outcome,
            reply: Some(reply),
        })
    }

    fn signal(&mut self, _s: &mut Session) -> Result<(), Failure> {
        Err(Failure::Setup(
            "codex transcripts take no signal step".into(),
        ))
    }
}

/// Names a response by its decision, which is a string or an object with one
/// member named after the decision. A response without one is an `answer`.
fn decision_outcome(decision: Option<&Value>) -> Option<&'static str> {
    let name = match decision {
        None => return Some("answer"),
        Some(Value::String(name)) => name.as_str(),
        Some(Value::Object(members)) if members.len() == 1 => members.keys().next()?.as_str(),
        Some(_) => return None,
    };
    [
        "accept",
        "acceptForSession",
        "acceptWithExecpolicyAmendment",
        "applyNetworkPolicyAmendment",
        "decline",
        "cancel",
    ]
    .into_iter()
    .find(|known| *known == name)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn decisions() {
        assert_eq!(decision_outcome(None), Some("answer"));
        assert_eq!(decision_outcome(Some(&json!("decline"))), Some("decline"));
        assert_eq!(
            decision_outcome(Some(
                &json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["ls"]}})
            )),
            Some("acceptWithExecpolicyAmendment")
        );
        assert_eq!(decision_outcome(Some(&json!("maybe"))), None);
    }

    #[test]
    fn arguments() {
        let ok = |args: &[&str]| parse_args(&args.iter().map(OsString::from).collect::<Vec<_>>());
        assert!(ok(&["app-server"]).is_ok());
        assert!(ok(&["app-server", "--listen", "stdio://"]).is_ok());
        assert!(ok(&["app-server", "--listen=stdio://", "--stdio"]).is_ok());
        assert!(ok(&["app-server", "--listen", "ws://127.0.0.1:1"]).is_err());
        assert!(ok(&["exec"]).is_err());
    }
}
