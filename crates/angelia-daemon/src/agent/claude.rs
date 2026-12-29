//! The Claude Code adapter, under ADR 0015 and ADR 0070.
//!
//! The adapter runs the unmodified `claude` binary in print mode with
//! stream-json on both sides, so one process holds the session across
//! turns. Each prompt is one user line on standard input, and each line of
//! standard output maps onto the turn and its items in [`stream`].
//! Permission prompts reach the daemon through the MCP tool of
//! [`permission`].
//!
//! The first process of a task names a new session with `--session-id`.
//! An interrupt sends SIGINT, which ends the turn and the process, so the
//! next turn starts a new process with `--resume` and the same session.
//! `--permission-mode manual` is the default approval mode, which the
//! pinned `claude` 2.1.356 reports as `default` in its `init` line, and the
//! flag wins over a mode a settings file chooses.
//!
//! Under ADR 0083 each turn carries the model, effort and mode the task
//! chose last. `claude` takes them only on its command line, so a turn that
//! changes one stops the idle process and starts one that resumes the
//! session. Plan only runs with `--permission-mode plan` and without the
//! file change tools, the permission prompt tool declines a file change
//! without asking, and a turn whose `init` line reports another mode is
//! stopped.
//!
//! The login stays inside the binary on the daemon host. No credential is
//! passed to the process, and only the members [`stream`] reads leave the
//! daemon.

pub mod permission;
mod stream;

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use angelia_protocol::agent::AgentStop;
use angelia_protocol::harness::{HarnessModel, ThinkingLevel};
use angelia_protocol::method::TurnStartParams;
use angelia_protocol::session::{Item, ItemContent, ItemStatus, Mode, Turn, TurnId, TurnStatus};
use angelia_protocol::task::TaskState;
use angelia_protocol::{ErrorObject, error_code};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::watch;

use self::stream::Mapper;
use super::{Agent, Exit, Launch, Supervisor};
use crate::session::{Adapter, Recorder, TurnContext};

/// The subcommand of `angelia-daemon` that relays MCP between `claude` and
/// the socket of its permission server.
pub const RELAY: &str = "mcp-relay";

/// The variables the adapter sets for `claude`. The task tool family is
/// off, so the agent keeps its plan with `TodoWrite`, which
/// `--allowedTools` lets it call without a prompt, since it changes
/// nothing outside the session. Under ADR 0074 no call to the permission
/// prompt tool moves to a background task, however long it waits.
const ENV: [(&str, &str); 2] = [
    ("CLAUDE_CODE_ENABLE_TASKS", "0"),
    ("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0"),
];

/// The tools a Plan only process starts without, under ADR 0083. The first
/// four change files, and `ExitPlanMode` would leave the planning mode
/// within the session. The pinned `claude` offers neither `MultiEdit` nor
/// `ExitPlanMode` in print mode, and the list names them for a later
/// version. A call of one that still reaches the permission prompt tool is
/// declined without asking.
const PLAN_DISALLOWED: [&str; 5] = ["Write", "Edit", "MultiEdit", "NotebookEdit", "ExitPlanMode"];

/// A model `harness/list` reports for Claude Code.
struct Model {
    /// The full name, which `--model` takes and the `init` line reports.
    id: &'static str,
    name: &'static str,
    /// Whether the pinned `claude` starts with it when no `--model` names
    /// one.
    default: bool,
}

/// The models of the pinned `claude` 2.1.356, which lists none itself.
/// Each is the full name the `init` line reports for one alias the help
/// text names, and ADR 0083 records how they were observed.
const MODELS: [Model; 4] = [
    Model {
        id: "claude-fable-5-2",
        name: "Fable 5.2",
        default: false,
    },
    Model {
        id: "claude-opus-5-6",
        name: "Opus 5.6",
        default: true,
    },
    Model {
        id: "claude-sonnet-5-6",
        name: "Sonnet 5.6",
        default: false,
    },
    Model {
        id: "claude-haiku-5-5",
        name: "Haiku 5.5",
        default: false,
    },
];

/// The values of `--effort`, which the help text of the pinned `claude`
/// lists and the binary checks. They are the thinking levels of every
/// model, and the binary's own default is not reported.
const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The models `harness/list` reports for Claude Code, each with the levels
/// of `--effort`.
pub fn models() -> Vec<HarnessModel> {
    MODELS
        .iter()
        .map(|model| HarnessModel {
            id: model.id.to_owned(),
            name: model.name.to_owned(),
            description: None,
            default: model.default,
            hidden: false,
            levels: LEVELS
                .iter()
                .map(|level| ThinkingLevel {
                    id: (*level).to_owned(),
                    name: (*level).to_owned(),
                    description: None,
                })
                .collect(),
            default_level: None,
        })
        .collect()
}

/// How long a permission prompt waits for a client under ADR 0074.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// How much longer `claude` waits for the tool than a prompt waits for a
/// client, so the daemon's answer arrives first.
const TOOL_MARGIN: Duration = Duration::from_secs(60);

/// Where the adapter finds what it needs besides the supervisor.
#[derive(Clone, Debug)]
pub struct Options {
    /// The `angelia-daemon` binary, which `claude` starts as the MCP relay.
    /// Without it no session starts.
    pub relay: Option<PathBuf>,
    /// The directory of the permission servers' sockets.
    pub sockets: PathBuf,
    /// How long a permission prompt waits for a client before the daemon
    /// denies it, which is [`PROMPT_TIMEOUT`] outside tests.
    pub prompt_timeout: Duration,
}

/// Numbers the sockets of the permission servers.
static SOCKETS: AtomicU64 = AtomicU64::new(1);

/// The Claude Code adapter of one task.
pub fn adapter(supervisor: Supervisor, recorder: Recorder, options: Options) -> Arc<dyn Adapter> {
    let mapper = Arc::new(Mutex::new(Mapper::new(
        recorder.clone(),
        supervisor.clone(),
    )));
    Arc::new(Claude {
        supervisor,
        recorder,
        options,
        mapper,
        session: Mutex::new(Session {
            id: uuid::Uuid::now_v7().to_string(),
            started: false,
        }),
        process: tokio::sync::Mutex::new(None),
        choice: Mutex::default(),
    })
}

struct Claude {
    supervisor: Supervisor,
    recorder: Recorder,
    options: Options,
    mapper: Arc<Mutex<Mapper>>,
    session: Mutex<Session>,
    /// The model, level and mode the task's turns chose last, which every later
    /// turn carries again.
    choice: Mutex<Choice>,
    /// The process that runs, held while a turn starts so two turns cannot
    /// start one process each.
    process: tokio::sync::Mutex<Option<Process>>,
}

/// The vendor session the turns continue.
struct Session {
    /// The session id, which `--session-id` names and `--resume` continues.
    id: String,
    /// Whether a process has started the session, so the next one resumes
    /// it.
    started: bool,
}

struct Process {
    stdin: ChildStdin,
    exit: watch::Receiver<Option<Exit>>,
    /// The model, level and mode the process was started with.
    choice: Choice,
    /// The task that maps standard output, which ends after the process.
    reader: tokio::task::JoinHandle<()>,
}

/// What the turns of a task chose. Each member is absent until a turn names
/// it, and `claude` then starts with its own default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    model: Option<String>,
    thinking: Option<String>,
    mode: Option<Mode>,
}

impl Choice {
    /// This choice with what `params` names in place of it.
    fn with(&self, params: &TurnStartParams) -> Choice {
        Choice {
            model: params.model.clone().or_else(|| self.model.clone()),
            thinking: params.thinking.clone().or_else(|| self.thinking.clone()),
            mode: params.mode.or(self.mode),
        }
    }

    fn plan(&self) -> bool {
        self.mode == Some(Mode::Plan)
    }

    /// The flags of a process in this choice. `--permission-mode` is `plan`
    /// for Plan only, which also starts without [`PLAN_DISALLOWED`], and
    /// `manual` for the default approval mode. Each flag with a value is one
    /// argument, so a value can never be read as a flag of its own.
    fn args(&self) -> Vec<String> {
        let mode = if self.plan() { "plan" } else { "manual" };
        let mut args = vec!["--permission-mode".to_owned(), mode.to_owned()];
        if let Some(model) = &self.model {
            args.push(format!("--model={model}"));
        }
        if let Some(level) = &self.thinking {
            args.push(format!("--effort={level}"));
        }
        if self.plan() {
            args.push(format!("--disallowedTools={}", PLAN_DISALLOWED.join(",")));
        }
        args
    }

    /// Whether a process started with `self` serves a turn that chose
    /// `next`. A build turn and a turn that names no mode both run in the
    /// default mode.
    fn serves(&self, next: &Choice) -> bool {
        self.model == next.model && self.thinking == next.thinking && self.plan() == next.plan()
    }
}

fn refused(message: String) -> ErrorObject {
    ErrorObject::new(error_code::AGENT_REFUSED, message)
}

/// Refuses a turn whose model or thinking level `harness/list` does not
/// report for Claude Code, so no value from a client reaches the command
/// line unchecked.
fn unsupported(params: &TurnStartParams) -> Result<(), ErrorObject> {
    let invalid = |message: String| Err(ErrorObject::new(error_code::INVALID_PARAMS, message));
    if let Some(model) = params.model.as_deref()
        && !MODELS.iter().any(|known| known.id == model)
    {
        return invalid(format!("claude on this daemon offers no model `{model}`"));
    }
    if let Some(level) = params.thinking.as_deref()
        && !LEVELS.contains(&level)
    {
        return invalid(format!(
            "claude on this daemon offers no thinking level `{level}`"
        ));
    }
    Ok(())
}

impl Claude {
    fn mapper(&self) -> MutexGuard<'_, Mapper> {
        self.mapper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn choice(&self) -> MutexGuard<'_, Choice> {
        self.choice.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The arguments for a process that serves permission prompts on
    /// `socket`, that starts or resumes the session, and that runs with the
    /// model, level and mode of `choice`.
    fn args(&self, relay: &Path, socket: &Path, choice: &Choice) -> Vec<String> {
        let config = mcp_config(relay, socket, self.options.prompt_timeout);
        let session = self.session();
        let session_flag = if session.started {
            "--resume"
        } else {
            "--session-id"
        };
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            &format!("mcp__{}__{}", permission::SERVER, permission::TOOL),
            "--mcp-config",
            &config.to_string(),
            "--strict-mcp-config",
            "--allowedTools=TodoWrite",
            session_flag,
            &session.id,
        ]
        .map(str::to_owned)
        .to_vec();
        args.extend(choice.args());
        args
    }

    /// Starts `claude` for `context` with its permission server, in the
    /// model, level and mode of `choice`.
    fn spawn(&self, context: &TurnContext, choice: &Choice) -> Result<Process, ErrorObject> {
        let relay = self.options.relay.as_deref().ok_or_else(|| {
            refused("the daemon cannot name its own binary, which serves the permission prompts of `claude`".to_owned())
        })?;
        let (listener, socket) = self.listen().map_err(|error| {
            refused(format!(
                "cannot listen for the permission prompts of `claude` in {}: {error}",
                self.options.sockets.display()
            ))
        })?;
        if let Some(id) = self.mapper().session_id() {
            self.session().id = id;
        }
        let launch = Launch {
            agent: Agent::Claude,
            args: self.args(relay, &socket, choice),
            env: ENV
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect::<BTreeMap<_, _>>(),
        };
        let io = match self
            .supervisor
            .start(&launch, &context.workspace, &context.environment)
        {
            Ok(io) => io,
            Err(error) => {
                let _ = std::fs::remove_file(&socket);
                return Err(error.to_error_object());
            }
        };
        self.session().started = true;
        self.mapper().root(&context.workspace.path);

        let server = tokio::spawn(permission::serve(
            listener,
            Arc::new(permission::Context {
                recorder: self.recorder.clone(),
                supervisor: self.supervisor.clone(),
                mapper: Arc::clone(&self.mapper),
                timeout: self.options.prompt_timeout,
            }),
        ));
        let reader = tokio::spawn(read(
            io.stdout,
            io.exit.clone(),
            Arc::clone(&self.mapper),
            server,
            socket,
        ));
        Ok(Process {
            stdin: io.stdin,
            exit: io.exit,
            choice: choice.clone(),
            reader,
        })
    }

    /// Ends the process in `slot` before a new one starts. A process that
    /// still runs between turns but was started with another model, level or mode
    /// is stopped for a restart, which reports no task state. Either way the
    /// old reader finishes first, so its end of the process cannot end the
    /// turn of the new one.
    async fn retire(&self, slot: &mut Option<Process>) {
        let Some(old) = slot.take() else {
            return;
        };
        if old.exit.borrow().is_none() {
            let _ = self
                .supervisor
                .stop(self.recorder.task(), AgentStop::Restart)
                .await;
        }
        let _ = old.reader.await;
    }

    /// Binds a new socket in the sockets directory, which only the daemon's
    /// user may enter.
    fn listen(&self) -> io::Result<(UnixListener, PathBuf)> {
        let dir = &self.options.sockets;
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let socket = dir.join(format!(
            "{}-{}.sock",
            std::process::id(),
            SOCKETS.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::remove_file(&socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        Ok((UnixListener::bind(&socket)?, socket))
    }
}

#[async_trait::async_trait]
impl Adapter for Claude {
    async fn turn(
        &self,
        context: TurnContext,
        params: TurnStartParams,
    ) -> Result<TurnId, ErrorObject> {
        unsupported(&params)?;
        let choice = self.choice().with(&params);
        let text = params.text;
        let mut process = self.process.lock().await;
        if let Some(turn) = &self.mapper().turn {
            return Err(refused(format!(
                "turn {} of task {} still runs",
                turn.id,
                self.recorder.task()
            )));
        }
        // The pinned `claude` takes its model, effort and permission mode
        // only on the command line, so a turn that changes one starts a new
        // process that resumes the session.
        let fresh = process.as_ref().is_none_or(|process| {
            process.exit.borrow().is_some() || !process.choice.serves(&choice)
        });
        if fresh {
            self.retire(&mut process).await;
            *process = Some(self.spawn(&context, &choice)?);
        } else {
            self.supervisor
                .report(self.recorder.task(), TaskState::Running);
        }
        let Some(running) = process.as_mut() else {
            return Err(refused("no `claude` process runs".to_owned()));
        };

        // The choice holds for later turns once a process runs in it.
        *self.choice() = choice.clone();

        let turn = Turn {
            id: self.recorder.turn_id(),
            status: TurnStatus::InProgress,
            model: choice.model.clone().or_else(|| self.mapper().model()),
            thinking: choice.thinking.clone(),
            mode: choice.mode,
            usage: None,
            error: None,
            items: Vec::new(),
        };
        self.recorder.turn_started(&turn);
        let prompt = Item {
            id: self.recorder.item_id(),
            status: ItemStatus::Completed,
            content: ItemContent::UserMessage { text: text.clone() },
        };
        self.recorder.item_started(&turn.id, &prompt);
        self.mapper().start(turn.clone(), fresh, choice.plan());

        let session = self.session().id.clone();
        let line = json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "session_id": session,
        });
        let mut bytes = line.to_string();
        bytes.push('\n');
        let written = async {
            running.stdin.write_all(bytes.as_bytes()).await?;
            running.stdin.flush().await
        }
        .await;
        if let Err(error) = written {
            let message = format!("cannot send the prompt to `claude`: {error}");
            self.mapper().exited(message.clone());
            return Err(ErrorObject::new(error_code::INTERNAL_ERROR, message));
        }
        Ok(turn.id)
    }

    async fn interrupt(&self, turn: &TurnId) -> Result<(), ErrorObject> {
        {
            let mut mapper = self.mapper();
            if mapper.turn.as_ref().map(|running| &running.id) != Some(turn) {
                return Err(refused(format!(
                    "turn {turn} of task {} is not running",
                    self.recorder.task()
                )));
            }
            mapper.interrupting = true;
        }
        self.supervisor
            .interrupt(self.recorder.task())
            .map_err(|error| error.to_error_object())
    }
}

/// The `--mcp-config` of a process whose permission server listens on
/// `socket`. The server's `timeout` is the tool timeout of `claude` for it.
/// It is a minute longer than `prompt_timeout`, so the daemon's answer
/// arrives first.
fn mcp_config(relay: &Path, socket: &Path, prompt_timeout: Duration) -> Value {
    let timeout = (prompt_timeout + TOOL_MARGIN).as_millis();
    json!({"mcpServers": {permission::SERVER: {
        "type": "stdio",
        "command": relay,
        "args": [RELAY, socket],
        "timeout": u64::try_from(timeout).unwrap_or(u64::MAX),
    }}})
}

/// Maps the standard output of one process until it closes, then ends a
/// turn the process left running and stops its permission server.
async fn read(
    stdout: ChildStdout,
    mut exit: watch::Receiver<Option<Exit>>,
    mapper: Arc<Mutex<Mapper>>,
    server: tokio::task::JoinHandle<()>,
    socket: PathBuf,
) {
    let lock = || mapper.lock().unwrap_or_else(PoisonError::into_inner);
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(line) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        lock().line(&line);
    }
    let exit = super::exited(&mut exit).await;
    server.abort();
    let _ = std::fs::remove_file(&socket);
    let how = match exit.as_ref().map(|exit| (exit.code, exit.signal)) {
        Some((Some(code), _)) => format!("status {code}"),
        Some((None, Some(signal))) => format!("signal {signal}"),
        _ => "no status".to_owned(),
    };
    let last = exit
        .as_ref()
        .and_then(|exit| exit.log.iter().rev().find(|line| !line.is_empty()))
        .map(|line| format!(": {line}"))
        .unwrap_or_default();
    // The supervisor reports the exit of the process itself.
    lock().exited(format!("`claude` exited with {how} during the turn{last}"));
}

/// Copies standard input to the socket at `socket` and the socket to
/// standard output, as `angelia-daemon mcp-relay` does for `claude`.
pub fn relay(socket: &Path) -> ExitCode {
    use std::io::Write as _;
    let stream = match std::os::unix::net::UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!(
                "angelia-daemon: cannot reach the permission server at {}: {error}",
                socket.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let Ok(mut incoming) = stream.try_clone() else {
        return ExitCode::FAILURE;
    };
    std::thread::spawn(move || {
        let mut outgoing = stream;
        let _ = io::copy(&mut io::stdin().lock(), &mut outgoing);
        let _ = outgoing.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let mut buffer = [0; 8192];
    loop {
        match io::Read::read(&mut incoming, &mut buffer) {
            Ok(0) | Err(_) => return ExitCode::SUCCESS,
            Ok(read) => {
                if stdout
                    .write_all(&buffer[..read])
                    .and_then(|()| stdout.flush())
                    .is_err()
                {
                    return ExitCode::SUCCESS;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
