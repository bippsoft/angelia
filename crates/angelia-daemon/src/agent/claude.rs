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
    })
}

struct Claude {
    supervisor: Supervisor,
    recorder: Recorder,
    options: Options,
    mapper: Arc<Mutex<Mapper>>,
    session: Mutex<Session>,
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
}

fn refused(message: String) -> ErrorObject {
    ErrorObject::new(error_code::AGENT_REFUSED, message)
}

/// Refuses a turn that names a model, a thinking level or Plan only, which
/// `harness/list` does not report for Claude Code until issue #142 builds
/// them. A turn in Plan only must not run in the default mode instead.
fn unsupported(params: &TurnStartParams) -> Result<(), ErrorObject> {
    let named = [
        params.model.as_ref().map(|_| "`model`"),
        params.thinking.as_ref().map(|_| "`thinking`"),
        (params.mode == Some(Mode::Plan)).then_some("the mode `plan`"),
    ];
    let named: Vec<&str> = named.into_iter().flatten().collect();
    if named.is_empty() {
        return Ok(());
    }
    Err(ErrorObject::new(
        error_code::INVALID_PARAMS,
        format!(
            "claude on this daemon takes no {}, since `harness/list` reports none of them",
            named.join(" or ")
        ),
    ))
}

impl Claude {
    fn mapper(&self) -> MutexGuard<'_, Mapper> {
        self.mapper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The arguments for a process that serves permission prompts on
    /// `socket`, and that starts or resumes the session.
    fn args(&self, relay: &Path, socket: &Path) -> Vec<String> {
        let config = mcp_config(relay, socket, self.options.prompt_timeout);
        let session = self.session();
        let session_flag = if session.started {
            "--resume"
        } else {
            "--session-id"
        };
        [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-mode",
            "manual",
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
        .to_vec()
    }

    /// Starts `claude` for `context` with its permission server.
    fn spawn(&self, context: &TurnContext) -> Result<Process, ErrorObject> {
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
            args: self.args(relay, &socket),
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
        tokio::spawn(read(
            io.stdout,
            io.exit.clone(),
            Arc::clone(&self.mapper),
            server,
            socket,
        ));
        Ok(Process {
            stdin: io.stdin,
            exit: io.exit,
        })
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
        let text = params.text;
        let mut process = self.process.lock().await;
        if let Some(turn) = &self.mapper().turn {
            return Err(refused(format!(
                "turn {} of task {} still runs",
                turn.id,
                self.recorder.task()
            )));
        }
        let fresh = process
            .as_ref()
            .is_none_or(|process| process.exit.borrow().is_some());
        if fresh {
            *process = Some(self.spawn(&context)?);
        } else {
            self.supervisor
                .report(self.recorder.task(), TaskState::Running);
        }
        let Some(running) = process.as_mut() else {
            return Err(refused("no `claude` process runs".to_owned()));
        };

        let turn = Turn {
            id: self.recorder.turn_id(),
            status: TurnStatus::InProgress,
            model: self.mapper().model(),
            thinking: None,
            mode: None,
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
        self.mapper().start(turn.clone(), fresh);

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
