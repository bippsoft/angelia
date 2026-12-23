//! The `angelia-fake-agent` program, a stand-in for the `claude` and `codex`
//! binaries under ADR 0028. It speaks Claude Code stream-json or the Codex
//! App Server protocol over stdio and replays a scripted transcript in the
//! format of ADR 0040, so end-to-end tests need no vendor login and no
//! network.
//!
//! The protocol comes from `--fake-protocol`, then `ANGELIA_FAKE_AGENT_PROTOCOL`,
//! then the name the program was invoked as, so a link named `claude` or
//! `codex` selects it. The transcript comes from `--fake-transcript` or
//! `ANGELIA_FAKE_AGENT_TRANSCRIPT`. Both options must come before the vendor
//! arguments, which the daemon passes as it would to the real binary.

mod claude;
mod codex;
mod inbox;
mod run;
mod template;
mod transcript;

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::inbox::{Inbox, Output};
use crate::run::Session;
use crate::template::Vars;
use crate::transcript::{Protocol, Transcript};

/// Exit status for a problem with the fake agent's own options or transcript.
const EXIT_SETUP: i32 = 2;
/// Exit status when the driver did not follow the transcript.
const EXIT_MISMATCH: i32 = 3;

/// Why the program stops early.
#[derive(Debug)]
pub enum Failure {
    /// An error the vendor binary also reports, with its exit status.
    Vendor { code: i32, message: String },
    /// The fake agent's options or transcript are wrong.
    Setup(String),
    /// The driver sent something the transcript did not expect.
    Mismatch(String),
}

impl Failure {
    fn exit_code(&self) -> i32 {
        match self {
            Failure::Vendor { code, .. } => *code,
            Failure::Setup(_) => EXIT_SETUP,
            Failure::Mismatch(_) => EXIT_MISMATCH,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Vendor { message, .. } => f.write_str(message),
            Failure::Setup(message) => write!(f, "angelia-fake-agent: {message}"),
            Failure::Mismatch(message) => {
                write!(f, "angelia-fake-agent: transcript mismatch: {message}")
            }
        }
    }
}

fn main() {
    let code = match run_main() {
        Ok(code) => code,
        Err(failure) => {
            eprintln!("{failure}");
            failure.exit_code()
        }
    };
    std::process::exit(code);
}

fn run_main() -> Result<i32, Failure> {
    let mut args = std::env::args_os();
    let invoked_as = args.next();
    let mut rest: Vec<OsString> = args.collect();

    let mut protocol = std::env::var("ANGELIA_FAKE_AGENT_PROTOCOL")
        .ok()
        .map(|name| parse_protocol(&name))
        .transpose()?
        .or_else(|| invoked_as.as_deref().and_then(protocol_from_name));
    let mut transcript_path = std::env::var_os("ANGELIA_FAKE_AGENT_TRANSCRIPT").map(PathBuf::from);

    // The fake agent's own options come first, so they never mix with the
    // vendor arguments that follow.
    while let Some(first) = rest.first().and_then(|arg| arg.to_str()).map(str::to_owned) {
        let (name, inline) = match first.split_once('=') {
            Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
            None => (first.clone(), None),
        };
        if name != "--fake-protocol" && name != "--fake-transcript" {
            break;
        }
        rest.remove(0);
        let value = match inline {
            Some(value) => value,
            None if rest.is_empty() => {
                return Err(Failure::Setup(format!("{name} needs a value")));
            }
            None => rest.remove(0).to_string_lossy().into_owned(),
        };
        if name == "--fake-protocol" {
            protocol = Some(parse_protocol(&value)?);
        } else {
            transcript_path = Some(PathBuf::from(value));
        }
    }

    let protocol = protocol.ok_or_else(|| {
        Failure::Setup(
            "no protocol, so pass --fake-protocol claude or codex, or invoke the program as claude or codex"
                .into(),
        )
    })?;
    let transcript_path = transcript_path.ok_or_else(|| {
        Failure::Setup(
            "no transcript, so pass --fake-transcript or set ANGELIA_FAKE_AGENT_TRANSCRIPT".into(),
        )
    })?;
    let transcript = Transcript::load(&transcript_path)?;
    if transcript.protocol != protocol {
        return Err(Failure::Setup(format!(
            "{} is a {} transcript, and the program runs as {}",
            transcript_path.display(),
            transcript.protocol,
            protocol
        )));
    }

    let mut session = Session {
        vars: Vars::new(transcript.vars.clone()),
        inbox: Inbox::new(),
        out: Output::new(),
    };
    let cwd = std::env::current_dir()
        .map_err(|err| Failure::Setup(format!("cannot read the working directory: {err}")))?;
    session
        .vars
        .set("cwd", cwd.to_string_lossy().into_owned().into());

    match protocol {
        Protocol::Claude => {
            let mut wire = claude::Claude::start(&rest, &mut session)?;
            session.inbox.spawn_stdin();
            run::run(&transcript.steps, &mut wire, &mut session)
        }
        Protocol::Codex => {
            let mut wire = codex::Codex::start(&rest, &mut session)?;
            session.inbox.spawn_stdin();
            run::run(&transcript.steps, &mut wire, &mut session)
        }
    }
}

fn parse_protocol(name: &str) -> Result<Protocol, Failure> {
    match name {
        "claude" => Ok(Protocol::Claude),
        "codex" => Ok(Protocol::Codex),
        other => Err(Failure::Setup(format!(
            "unknown protocol `{other}`, expected claude or codex"
        ))),
    }
}

fn protocol_from_name(invoked_as: &std::ffi::OsStr) -> Option<Protocol> {
    let name = Path::new(invoked_as).file_name()?.to_str()?;
    parse_protocol(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_name() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-fake-agent");
    }

    #[test]
    fn protocol_follows_the_invoked_name() {
        assert_eq!(
            protocol_from_name("/nix/store/x/bin/claude".as_ref()),
            Some(Protocol::Claude)
        );
        assert_eq!(protocol_from_name("codex".as_ref()), Some(Protocol::Codex));
        assert_eq!(protocol_from_name("angelia-fake-agent".as_ref()), None);
    }
}
