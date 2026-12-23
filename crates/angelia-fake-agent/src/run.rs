//! Runs the steps of a transcript against one protocol.

use std::time::Instant;

use serde_json::Value;

use crate::Failure;
use crate::inbox::{Inbox, Output};
use crate::template::{Vars, matches};
use crate::transcript::Step;

pub struct Session {
    pub vars: Vars,
    pub inbox: Inbox,
    pub out: Output,
}

/// What the driver sent while a step waited.
pub enum Received {
    Message(Value),
    /// stdin reached end of file.
    Eof,
    /// SIGINT, for the protocols that use it.
    Interrupt,
    /// The deadline passed.
    Timeout,
}

/// The driver's answer to a request step.
pub struct Answer {
    pub outcome: &'static str,
    /// The message to capture from, when the answer was a message.
    pub reply: Option<Value>,
}

/// The parts of a run that differ between Claude Code and Codex.
pub trait Wire {
    /// Adjusts a line before it is written, or drops it.
    fn outgoing(&mut self, line: Value) -> Option<Value>;

    /// The next message from the driver, after the protocol has handled
    /// malformed or premature input the way the vendor binary does.
    fn incoming(&mut self, s: &mut Session, deadline: Option<Instant>)
    -> Result<Received, Failure>;

    /// The prompt text of an input message, for the `text` check.
    fn prompt_text(&self, message: &Value) -> Option<String>;

    /// Called after an expect step matched, to set protocol variables.
    fn expected(&mut self, _message: &Value, _vars: &mut Vars) {}

    /// Sends a request step's message and waits for its answer.
    fn request(
        &mut self,
        s: &mut Session,
        message: Value,
        deadline: Option<Instant>,
    ) -> Result<Answer, Failure>;

    /// Waits for SIGINT.
    fn signal(&mut self, s: &mut Session) -> Result<(), Failure>;
}

enum Flow {
    Next,
    End(i32),
    Exit(i32),
}

/// Runs `steps`, then waits for stdin to close, and returns the exit status.
pub fn run(steps: &[Step], wire: &mut dyn Wire, s: &mut Session) -> Result<i32, Failure> {
    let code = match run_steps(steps, wire, s, "")? {
        Flow::Exit(code) => return Ok(code),
        Flow::Next => 0,
        Flow::End(code) => code,
    };
    match wire.incoming(s, None)? {
        Received::Message(message) => Err(Failure::Mismatch(format!(
            "the transcript has ended, and the driver sent {message}"
        ))),
        Received::Eof | Received::Interrupt | Received::Timeout => Ok(code),
    }
}

fn run_steps(
    steps: &[Step],
    wire: &mut dyn Wire,
    s: &mut Session,
    path: &str,
) -> Result<Flow, Failure> {
    for (index, step) in steps.iter().enumerate() {
        let here = format!("{path}step {}", index + 1);
        let at = |err: String| Failure::Mismatch(format!("{here}: {err}"));
        match step {
            Step::Emit(lines) => {
                for line in lines {
                    let line = s.vars.render(line).map_err(at)?;
                    if let Some(line) = wire.outgoing(line) {
                        s.out.line(&line)?;
                    }
                }
            }
            Step::Expect {
                pattern,
                text,
                capture,
            } => {
                let message = match wire.incoming(s, None)? {
                    Received::Message(message) => message,
                    Received::Eof => return Err(at("the driver closed stdin".into())),
                    Received::Interrupt => return Err(at("the driver sent SIGINT".into())),
                    Received::Timeout => return Err(at("no input arrived".into())),
                };
                if let Some(pattern) = pattern {
                    let pattern = s.vars.render(pattern).map_err(at)?;
                    matches(&pattern, &message).map_err(|err| at(format!("{err} in {message}")))?;
                }
                if let Some(text) = text {
                    let want = s.vars.render_text(text).map_err(at)?;
                    let have = wire.prompt_text(&message);
                    if have.as_deref() != Some(want.as_str()) {
                        return Err(at(format!(
                            "expected the prompt {want:?}, got {have:?} in {message}"
                        )));
                    }
                }
                wire.expected(&message, &mut s.vars);
                s.vars.capture(capture, &message).map_err(at)?;
            }
            Step::Signal => wire.signal(s)?,
            Step::Request {
                message,
                timeout,
                branches,
            } => {
                let message = s.vars.render(message).map_err(at)?;
                let deadline = timeout.map(|timeout| Instant::now() + timeout);
                let answer = wire.request(s, message, deadline)?;
                let branch = branches.get(answer.outcome).ok_or_else(|| {
                    at(format!(
                        "the answer was `{}`, and the transcript has no branch for it{}",
                        answer.outcome,
                        answer
                            .reply
                            .as_ref()
                            .map(|reply| format!(" in {reply}"))
                            .unwrap_or_default()
                    ))
                })?;
                if !branch.capture.is_empty() {
                    let reply = answer.reply.as_ref().ok_or_else(|| {
                        at(format!("`{}` has nothing to capture", answer.outcome))
                    })?;
                    s.vars.capture(&branch.capture, reply).map_err(at)?;
                }
                let inner = format!("{here}, branch {}, ", answer.outcome);
                match run_steps(&branch.steps, wire, s, &inner)? {
                    Flow::Next => {}
                    flow => return Ok(flow),
                }
            }
            Step::Pause(duration) => std::thread::sleep(*duration),
            Step::Stderr(text) => eprintln!("{}", s.vars.render_text(text).map_err(at)?),
            Step::End(code) => return Ok(Flow::End(*code)),
            Step::Exit(code) => return Ok(Flow::Exit(*code)),
        }
    }
    Ok(Flow::Next)
}
