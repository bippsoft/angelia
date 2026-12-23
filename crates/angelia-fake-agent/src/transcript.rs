//! The transcript format of ADR 0040, version 1.
//!
//! A transcript is a TOML file naming its protocol, its variables and a list
//! of steps. Vendor messages and input patterns are JSON text inside TOML
//! strings, because TOML has no `null` and the vendor protocols use it.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::Failure;

/// The one transcript format version this build reads.
pub const FORMAT: u32 = 1;

/// The answers a Claude permission prompt can get.
const CLAUDE_OUTCOMES: &[&str] = &[
    "allow",
    "deny",
    "deny_interrupt",
    "invalid",
    "interrupt",
    "timeout",
];

/// The answers a Codex server request can get. The decision values are the
/// vendor's, `answer` is a response without a decision, `error` is a
/// JSON-RPC error response, and `interrupt` is a `turn/interrupt` request.
const CODEX_OUTCOMES: &[&str] = &[
    "accept",
    "acceptForSession",
    "acceptWithExecpolicyAmendment",
    "applyNetworkPolicyAmendment",
    "decline",
    "cancel",
    "answer",
    "error",
    "interrupt",
    "timeout",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Claude,
    Codex,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Protocol::Claude => "claude",
            Protocol::Codex => "codex",
        })
    }
}

/// A loaded and checked transcript.
pub struct Transcript {
    pub protocol: Protocol,
    pub vars: BTreeMap<String, Value>,
    pub steps: Vec<Step>,
}

/// Variable names paired with the JSON pointers they read.
pub type Captures = Vec<(String, String)>;

pub enum Step {
    /// Write each value as one line.
    Emit(Vec<Value>),
    /// Read the next message from the driver and check it.
    Expect {
        pattern: Option<Value>,
        text: Option<String>,
        capture: Captures,
    },
    /// Wait for SIGINT, which is how the daemon interrupts `claude`.
    Signal,
    /// Ask the driver something and branch on the answer.
    Request {
        message: Value,
        timeout: Option<Duration>,
        branches: BTreeMap<String, Branch>,
    },
    Pause(Duration),
    Stderr(String),
    /// Stop the script, then exit with this status once stdin closes.
    End(i32),
    /// Exit at once with this status.
    Exit(i32),
}

pub struct Branch {
    pub capture: Captures,
    pub steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTranscript {
    format: u32,
    protocol: Protocol,
    #[serde(default, rename = "description")]
    _description: Option<String>,
    #[serde(default, rename = "covers")]
    _covers: Vec<String>,
    #[serde(default)]
    vars: BTreeMap<String, Value>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    #[serde(default, rename = "note")]
    _note: Option<String>,
    emit: Option<String>,
    expect: Option<String>,
    text: Option<String>,
    #[serde(default)]
    capture: BTreeMap<String, String>,
    signal: Option<String>,
    request: Option<String>,
    timeout_ms: Option<u64>,
    #[serde(default)]
    on: BTreeMap<String, RawBranch>,
    pause_ms: Option<u64>,
    stderr: Option<String>,
    end: Option<i32>,
    exit: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBranch {
    #[serde(default)]
    capture: BTreeMap<String, String>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

impl Transcript {
    pub fn load(path: &Path) -> Result<Self, Failure> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| Failure::Setup(format!("cannot read {}: {err}", path.display())))?;
        Self::parse(&text).map_err(|err| Failure::Setup(format!("{}: {err}", path.display())))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: RawTranscript = toml::from_str(text).map_err(|err| err.to_string())?;
        if raw.format != FORMAT {
            return Err(format!(
                "transcript format {} is not supported, this build reads format {FORMAT}",
                raw.format
            ));
        }
        let steps = convert_steps(raw.steps, raw.protocol, "")?;
        Ok(Self {
            protocol: raw.protocol,
            vars: raw.vars,
            steps,
        })
    }
}

fn convert_steps(raw: Vec<RawStep>, protocol: Protocol, path: &str) -> Result<Vec<Step>, String> {
    raw.into_iter()
        .enumerate()
        .map(|(index, step)| {
            let here = format!("{path}step {}", index + 1);
            convert_step(step, protocol, &here).map_err(|err| format!("{here}: {err}"))
        })
        .collect()
}

fn convert_step(raw: RawStep, protocol: Protocol, here: &str) -> Result<Step, String> {
    let actions = [
        raw.emit.is_some(),
        raw.expect.is_some() || raw.text.is_some(),
        raw.signal.is_some(),
        raw.request.is_some(),
        raw.pause_ms.is_some(),
        raw.stderr.is_some(),
        raw.end.is_some(),
        raw.exit.is_some(),
    ];
    if actions.iter().filter(|set| **set).count() != 1 {
        return Err("a step needs exactly one of emit, expect, signal, request, pause_ms, stderr, end and exit".into());
    }
    let is_expect = raw.expect.is_some() || raw.text.is_some();
    if !raw.capture.is_empty() && !is_expect {
        return Err("capture belongs to an expect step or a request branch".into());
    }
    if (raw.timeout_ms.is_some() || !raw.on.is_empty()) && raw.request.is_none() {
        return Err("timeout_ms and on belong to a request step".into());
    }

    if let Some(text) = raw.emit {
        let lines = serde_json::Deserializer::from_str(&text)
            .into_iter::<Value>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("emit is not JSON: {err}"))?;
        if lines.is_empty() {
            return Err("emit holds no JSON value".into());
        }
        return Ok(Step::Emit(lines));
    }
    if is_expect {
        let pattern = raw
            .expect
            .map(|text| {
                serde_json::from_str(&text).map_err(|err| format!("expect is not JSON: {err}"))
            })
            .transpose()?;
        return Ok(Step::Expect {
            pattern,
            text: raw.text,
            capture: raw.capture.into_iter().collect(),
        });
    }
    if let Some(name) = raw.signal {
        if protocol != Protocol::Claude || name != "SIGINT" {
            return Err("signal takes SIGINT, and only in a claude transcript".into());
        }
        return Ok(Step::Signal);
    }
    if let Some(text) = raw.request {
        let message: Value =
            serde_json::from_str(&text).map_err(|err| format!("request is not JSON: {err}"))?;
        let allowed = match protocol {
            Protocol::Claude => {
                if !message.is_object() {
                    return Err(
                        "a claude request is the arguments object of the prompt tool".into(),
                    );
                }
                CLAUDE_OUTCOMES
            }
            Protocol::Codex => {
                if !message.get("method").is_some_and(Value::is_string) {
                    return Err("a codex request needs a method".into());
                }
                if message.get("id").is_some() {
                    return Err("a codex request gets its id from the fake agent".into());
                }
                CODEX_OUTCOMES
            }
        };
        if raw.on.is_empty() {
            return Err("a request needs at least one branch under `on`".into());
        }
        let mut branches = BTreeMap::new();
        for (outcome, branch) in raw.on {
            if !allowed.contains(&outcome.as_str()) {
                return Err(format!(
                    "`{outcome}` is not an answer a {protocol} request can get, expected one of {}",
                    allowed.join(", ")
                ));
            }
            if outcome == "timeout" && raw.timeout_ms.is_none() {
                return Err("a timeout branch needs timeout_ms".into());
            }
            let steps = convert_steps(
                branch.steps,
                protocol,
                &format!("{here}, branch {outcome}, "),
            )?;
            branches.insert(
                outcome,
                Branch {
                    capture: branch.capture.into_iter().collect(),
                    steps,
                },
            );
        }
        return Ok(Step::Request {
            message,
            timeout: raw.timeout_ms.map(Duration::from_millis),
            branches,
        });
    }
    if let Some(ms) = raw.pause_ms {
        return Ok(Step::Pause(Duration::from_millis(ms)));
    }
    if let Some(text) = raw.stderr {
        return Ok(Step::Stderr(text));
    }
    if let Some(code) = raw.end {
        return Ok(Step::End(code));
    }
    Ok(Step::Exit(raw.exit.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_step_kind() {
        let transcript = Transcript::parse(
            r#"
format = 1
protocol = "claude"

[vars]
session_id = "s"

[[steps]]
expect = '{"type": "user"}'
text = "hello"
capture = { id = "/uuid" }

[[steps]]
emit = '''
{"type": "system", "subtype": "init"}
{"type": "result", "result": null}
'''

[[steps]]
request = '{"tool_name": "Bash", "input": {}, "tool_use_id": "t"}'
timeout_ms = 10

[[steps.on.allow.steps]]
pause_ms = 1

[[steps.on.timeout.steps]]
exit = 1

[[steps]]
signal = "SIGINT"

[[steps]]
stderr = "x"

[[steps]]
end = 0
"#,
        )
        .unwrap();
        assert_eq!(transcript.steps.len(), 6);
        let Step::Emit(lines) = &transcript.steps[1] else {
            panic!("expected emit");
        };
        assert_eq!(lines.len(), 2);
        let Step::Request { branches, .. } = &transcript.steps[2] else {
            panic!("expected request");
        };
        assert_eq!(branches.keys().collect::<Vec<_>>(), ["allow", "timeout"]);
    }

    #[test]
    fn rejects_bad_transcripts() {
        let cases = [
            ("format = 2\nprotocol = \"codex\"", "format 2"),
            (
                "format = 1\nprotocol = \"codex\"\n[[steps]]\nemit = '{}'\npause_ms = 1",
                "exactly one",
            ),
            (
                "format = 1\nprotocol = \"codex\"\n[[steps]]\nsignal = \"SIGINT\"",
                "only in a claude",
            ),
            (
                "format = 1\nprotocol = \"codex\"\n[[steps]]\nrequest = '{\"method\": \"x\"}'\n[[steps.on.allow.steps]]\nend = 0",
                "`allow` is not an answer",
            ),
            (
                "format = 1\nprotocol = \"claude\"\n[[steps]]\nrequest = '{}'\n[[steps.on.timeout.steps]]\nend = 0",
                "needs timeout_ms",
            ),
            (
                "format = 1\nprotocol = \"claude\"\n[[steps]]\nemitt = '{}'",
                "unknown field",
            ),
        ];
        for (text, needle) in cases {
            let err = Transcript::parse(text).err().unwrap_or_default();
            assert!(err.contains(needle), "`{err}` should mention `{needle}`");
        }
    }
}
