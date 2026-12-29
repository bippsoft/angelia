//! The agent process of each task, under ADR 0065.
//!
//! An adapter, such as the Claude Code adapter of issue #36 or the Codex
//! adapter of issue #39, asks the [`Supervisor`] to start the agent of a
//! task with the arguments its protocol needs. The supervisor runs the
//! binary from the daemon's agent directory, which the modules set to the
//! `bin` of the tools package, so the agent comes from the daemon's own
//! closure and never from the task environment's `PATH`. The process runs
//! in the task workspace with the resolved environment of ADR 0018 applied
//! on top of the daemon's own, without the variables that configure the
//! daemon.
//!
//! The adapter gets the process's standard input and output and speaks its
//! protocol over them. The supervisor keeps the last lines of standard
//! error and reports the process. Every client of the tenant receives
//! `agent/status` when it starts and when it exits, and the coordinator
//! receives `task/report`, which moves the task to `running` at the start
//! and to `review` when the process exits on its own or at a shutdown. A
//! stop for an archive or a restart reports no state, since the task is
//! archived or keeps running.
//!
//! Until a sandbox tier exists, the supervisor refuses every argument that
//! lets the agent act without the user's approval, under ADR 0019.
//!
//! Each agent leads its own process group, so a stop reaches the tools it
//! started. A stop sends SIGTERM to the group and SIGKILL after
//! [`STOP_GRACE`]. The supervisor does not start an agent again on its own,
//! since only the adapter knows how to resume the agent's session.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use angelia_protocol::agent::{AgentState, AgentStatus, AgentStop, TaskReport};
use angelia_protocol::method::{AgentStatusNotice, NotificationMethod, TaskReportNotice};
use angelia_protocol::task::{TaskId, TaskState};
use angelia_protocol::workspace::Workspace;
use angelia_protocol::{Envelope, ErrorObject, Message, Routing, error_code};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{broadcast, watch};

use crate::enroll;
use crate::environment::ResolvedEnvironment;

/// The variables that configure the daemon itself. They never reach an
/// agent, since the agent has no use for them and `CREDENTIALS_DIRECTORY`
/// names where systemd keeps the join token.
pub const DAEMON_VARIABLES: [&str; 6] = [
    "ANGELIA_DAEMON_AGENT_DIR",
    "ANGELIA_DAEMON_COORDINATOR_URL",
    "ANGELIA_DAEMON_GITHUB_TOKEN_FILE",
    "ANGELIA_DAEMON_JOIN_TOKEN_FILE",
    "ANGELIA_DAEMON_SIGNERS_FILE",
    "CREDENTIALS_DIRECTORY",
];

/// How long a stopped agent has between SIGTERM and SIGKILL.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// How many lines of standard error an exit report keeps.
const LOG_LINES: usize = 40;

/// How long the supervisor reads standard error after the process exited.
const LOG_DRAIN: Duration = Duration::from_secs(1);

/// The agents the daemon runs, each from its own binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    /// Claude Code, as `claude` in stream-json mode under ADR 0015.
    Claude,
    /// Codex, as `codex app-server` under ADR 0016.
    Codex,
}

impl Agent {
    /// The name of the binary in the agent directory.
    pub fn binary(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    /// Why `args` would let the agent act without the user's approval, if
    /// they would. The flags are those the help text of the pinned
    /// `claude` 2.1.356 and `codex` 0.179.0 lists.
    pub fn refusal(self, args: &[String]) -> Option<String> {
        match self {
            Agent::Claude => {
                for flag in [
                    "--dangerously-skip-permissions",
                    "--allow-dangerously-skip-permissions",
                ] {
                    if args.iter().any(|arg| arg == flag) {
                        return Some(format!("`{flag}` skips permission prompts"));
                    }
                }
                let modes = values(args, "--permission-mode", None);
                if modes.is_empty() {
                    return Some(
                        "they name no `--permission-mode`, so a settings file could choose one"
                            .to_owned(),
                    );
                }
                modes
                    .into_iter()
                    .find(|mode| !CLAUDE_MODES.contains(&mode.as_str()))
                    .map(|mode| {
                        format!("the permission mode `{mode}` is neither `manual` nor `plan`")
                    })
            }
            Agent::Codex => {
                for flag in [
                    "--dangerously-bypass-approvals-and-sandbox",
                    "--approve-for-me",
                ] {
                    if args.iter().any(|arg| arg == flag) {
                        return Some(format!("`{flag}` answers approvals without the user"));
                    }
                }
                if values(args, "--ask-for-approval", Some("-a"))
                    .iter()
                    .any(|policy| unquoted(policy) == "never")
                {
                    return Some("the approval policy `never` asks the user nothing".to_owned());
                }
                if values(args, "--sandbox", Some("-s"))
                    .iter()
                    .any(|mode| unquoted(mode) == "danger-full-access")
                {
                    return Some(
                        "the sandbox mode `danger-full-access` turns the sandbox off".to_owned(),
                    );
                }
                values(args, "--config", Some("-c"))
                    .iter()
                    .filter_map(|setting| setting.split_once('='))
                    .find(|(key, value)| {
                        matches!(
                            (key.trim(), unquoted(value)),
                            ("approval_policy", "never") | ("sandbox_mode", "danger-full-access")
                        )
                    })
                    .map(|(key, value)| {
                        format!(
                            "the setting `{}={}` skips approvals or the sandbox",
                            key.trim(),
                            unquoted(value)
                        )
                    })
            }
        }
    }
}

/// The values of `--permission-mode` allowed before M3, `manual` for the
/// default approval mode of ADR 0019 and `plan` for Plan only under ADR 0060.
const CLAUDE_MODES: [&str; 2] = ["manual", "plan"];

/// Every value given to the flag `long`, or to its short form `short`, as
/// `--flag value`, `--flag=value`, `-f value` or `-fvalue`.
fn values(args: &[String], long: &str, short: Option<&str>) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == long || Some(arg.as_str()) == short {
            found.extend(rest.next().cloned());
        } else if let Some(value) = arg
            .strip_prefix(long)
            .and_then(|tail| tail.strip_prefix('='))
        {
            found.push(value.to_owned());
        } else if let Some(value) = short.and_then(|short| arg.strip_prefix(short)) {
            found.push(value.strip_prefix('=').unwrap_or(value).to_owned());
        }
    }
    found
}

/// A TOML or shell value without the quotes around it.
fn unquoted(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|inner| inner.strip_suffix('\''))
        })
        .unwrap_or(value)
}

/// What an adapter starts.
#[derive(Clone, Debug)]
pub struct Launch {
    pub agent: Agent,
    /// The arguments after the binary, which the adapter's protocol needs.
    pub args: Vec<String>,
    /// Variables the adapter sets on top of the task environment.
    pub env: BTreeMap<String, String>,
}

/// How an agent process ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Why the daemon stopped the process, when it did.
    pub stopped: Option<AgentStop>,
    /// The last lines of standard error.
    pub log: Vec<String>,
}

/// The pipes of a started agent and its exit, which an adapter holds.
/// Dropping `stdin` closes the agent's standard input.
pub struct AgentIo {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub exit: watch::Receiver<Option<Exit>>,
}

impl AgentIo {
    /// Waits until the process has exited. Only tests wait this way, since
    /// each adapter reads `exit` directly.
    #[cfg(test)]
    pub async fn exited(&mut self) -> Option<Exit> {
        exited(&mut self.exit).await
    }
}

/// Why an agent was not started or signalled.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(
        "the {agent} arguments are refused, since {reason}, and no sandbox tier backs the agent"
    )]
    Unsandboxed { agent: &'static str, reason: String },

    #[error(
        "this daemon has no agent directory, so set `--agent-dir` or `ANGELIA_DAEMON_AGENT_DIR` to the `bin` of its tools package"
    )]
    NoDirectory,

    #[error("the agent directory {} is not absolute", .0.display())]
    Relative(PathBuf),

    #[error("the agent directory {} holds no `{binary}`", dir.display())]
    Missing { dir: PathBuf, binary: &'static str },

    #[error("cannot start {}: {source}", path.display())]
    Spawn {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("the agent of task {0} is already running")]
    Running(TaskId),

    #[error("the agent of task {0} is not running")]
    NotRunning(TaskId),

    #[error("cannot signal the agent of task {task}: {source}")]
    Signal {
        task: TaskId,
        #[source]
        source: io::Error,
    },
}

impl AgentError {
    /// The JSON-RPC error a client receives for this refusal.
    pub fn to_error_object(&self) -> ErrorObject {
        let code = match self {
            AgentError::Signal { .. } => error_code::INTERNAL_ERROR,
            _ => error_code::AGENT_REFUSED,
        };
        ErrorObject::new(code, self.to_string())
    }
}

/// Starts, signals and stops the agent of each task, and reports each one.
/// A clone shares the processes and reports of the original.
#[derive(Clone)]
pub struct Supervisor {
    dir: Option<PathBuf>,
    grace: Duration,
    shared: Arc<Shared>,
}

/// What the supervisor shares with the task that waits on each process.
struct Shared {
    /// The state directory, whose enrollment record names the tenant.
    state: PathBuf,
    notices: broadcast::Sender<String>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    running: HashMap<TaskId, Running>,
    /// The last state reported for each task since the daemon started,
    /// which a new connection reports again.
    reported: BTreeMap<TaskId, TaskState>,
}

struct Running {
    /// The process id, which is also the id of its process group.
    pid: i32,
    stop: Option<AgentStop>,
    exit: watch::Receiver<Option<Exit>>,
}

impl Supervisor {
    /// A supervisor that runs agents from `dir` and sends its notifications
    /// through `notices` under the tenant of the enrollment in `state`.
    pub fn new(dir: Option<PathBuf>, state: &Path, notices: broadcast::Sender<String>) -> Self {
        Self {
            dir,
            grace: STOP_GRACE,
            shared: Arc::new(Shared {
                state: state.to_owned(),
                notices,
                inner: Mutex::default(),
            }),
        }
    }

    /// The same supervisor with another grace period between SIGTERM and
    /// SIGKILL.
    #[cfg(test)]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Starts the agent of `workspace`'s task in the workspace, with
    /// `environment` applied. The task moves to `running`.
    pub fn start(
        &self,
        launch: &Launch,
        workspace: &Workspace,
        environment: &ResolvedEnvironment,
    ) -> Result<AgentIo, AgentError> {
        let agent = launch.agent;
        if let Some(reason) = agent.refusal(&launch.args) {
            return Err(AgentError::Unsandboxed {
                agent: agent.binary(),
                reason,
            });
        }
        let dir = self.dir.as_deref().ok_or(AgentError::NoDirectory)?;
        if !dir.is_absolute() {
            return Err(AgentError::Relative(dir.to_owned()));
        }
        let task = workspace.task.clone();
        let path = dir.join(agent.binary());
        let mut command = command(&path, launch, workspace, environment);

        let mut inner = self.shared.lock();
        if inner.running.contains_key(&task) {
            return Err(AgentError::Running(task));
        }
        let mut child = command.spawn().map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => AgentError::Missing {
                dir: dir.to_owned(),
                binary: agent.binary(),
            },
            _ => AgentError::Spawn {
                path: path.clone(),
                source,
            },
        })?;
        let (Some(pid), Some(stdin), Some(stdout), Some(stderr)) = (
            child.id().and_then(|pid| i32::try_from(pid).ok()),
            child.stdin.take(),
            child.stdout.take(),
            child.stderr.take(),
        ) else {
            return Err(AgentError::Spawn {
                path,
                source: io::Error::other("the process has no id or no pipes"),
            });
        };
        let (sender, exit) = watch::channel(None);
        inner.running.insert(
            task.clone(),
            Running {
                pid,
                stop: None,
                exit: exit.clone(),
            },
        );
        drop(inner);

        println!(
            "Started {} for task {task} in {}.",
            agent.binary(),
            workspace.path
        );
        self.shared.status(&task, agent, None);
        self.shared.report(&task, TaskState::Running);
        tokio::spawn(wait(
            Arc::clone(&self.shared),
            task,
            agent,
            child,
            stderr,
            sender,
        ));
        Ok(AgentIo {
            stdin,
            stdout,
            exit,
        })
    }

    /// The path of `agent`'s binary in the agent directory, or why the
    /// daemon cannot start it.
    pub fn binary(&self, agent: Agent) -> Result<PathBuf, AgentError> {
        let dir = self.dir.as_deref().ok_or(AgentError::NoDirectory)?;
        if !dir.is_absolute() {
            return Err(AgentError::Relative(dir.to_owned()));
        }
        let path = dir.join(agent.binary());
        if !path.exists() {
            return Err(AgentError::Missing {
                dir: dir.to_owned(),
                binary: agent.binary(),
            });
        }
        Ok(path)
    }

    /// Starts `launch` in `dir` for no task, as `harness/list` does to ask
    /// the agent what it offers. The process gets the daemon's environment
    /// without the variables that configure the daemon, and no task
    /// environment. It leads its own process group, is killed when the
    /// child is dropped, and is never reported.
    pub fn probe(&self, launch: &Launch, dir: &Path) -> Result<Child, AgentError> {
        let agent = launch.agent;
        if let Some(reason) = agent.refusal(&launch.args) {
            return Err(AgentError::Unsandboxed {
                agent: agent.binary(),
                reason,
            });
        }
        let path = self.binary(agent)?;
        let mut command = Command::new(&path);
        command
            .args(&launch.args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        for name in DAEMON_VARIABLES {
            command.env_remove(name);
        }
        command.envs(&launch.env);
        command
            .spawn()
            .map_err(|source| AgentError::Spawn { path, source })
    }

    /// Reports the state an adapter sees the task in, such as `waiting`
    /// while an approval is open.
    pub fn report(&self, task: &TaskId, state: TaskState) {
        self.shared.report(task, state);
    }

    /// Sends SIGINT to the agent's process group, which is how the daemon
    /// interrupts `claude` under ADR 0040.
    pub fn interrupt(&self, task: &TaskId) -> Result<(), AgentError> {
        let pid = self
            .shared
            .lock()
            .running
            .get(task)
            .map(|running| running.pid)
            .ok_or_else(|| AgentError::NotRunning(task.clone()))?;
        signal_group(pid, libc::SIGINT).map_err(|source| AgentError::Signal {
            task: task.clone(),
            source,
        })
    }

    /// Whether the agent of `task` runs.
    pub fn is_running(&self, task: &TaskId) -> bool {
        self.shared.lock().running.contains_key(task)
    }

    /// Stops the agent of `task` for `why` and waits until it has exited.
    /// Returns `None` when no agent of the task runs.
    pub async fn stop(&self, task: &TaskId, why: AgentStop) -> Option<Exit> {
        let (pid, mut exit) = {
            let mut inner = self.shared.lock();
            let running = inner.running.get_mut(task)?;
            running.stop.get_or_insert(why);
            (running.pid, running.exit.clone())
        };
        // A group that is already gone has exited, which the wait reports.
        let _ = signal_group(pid, libc::SIGTERM);
        match tokio::time::timeout(self.grace, exited(&mut exit)).await {
            Ok(exit) => exit,
            Err(_) => {
                eprintln!(
                    "The agent of task {task} did not stop within {} s, so it gets SIGKILL.",
                    self.grace.as_secs_f64()
                );
                let _ = signal_group(pid, libc::SIGKILL);
                exited(&mut exit).await
            }
        }
    }

    /// Stops the agent of an archived task and forgets its reports, since
    /// an archived task has no later state.
    pub async fn archived(&self, task: &TaskId) {
        self.stop(task, AgentStop::Archive).await;
        self.shared.lock().reported.remove(task);
    }

    /// Stops every agent, as the daemon does before it exits. Each one
    /// reports `review`, which goes out before the connection closes.
    pub async fn shutdown(&self) {
        let tasks: Vec<TaskId> = self.shared.lock().running.keys().cloned().collect();
        futures_util::future::join_all(
            tasks
                .iter()
                .map(|task| self.stop(task, AgentStop::Shutdown)),
        )
        .await;
    }

    /// Sends the last report of every task again, as the daemon does on
    /// each new connection, so a report lost while the connection was down
    /// reaches the coordinator.
    pub fn report_again(&self) {
        let reported = self.shared.lock().reported.clone();
        for (task, state) in reported {
            self.shared.notify::<TaskReportNotice>(&TaskReport {
                task,
                state,
                landed: None,
                stopped: None,
            });
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // No code panics while holding the lock, so a poisoned one is intact.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, task: &TaskId, state: TaskState) {
        self.lock().reported.insert(task.clone(), state);
        self.notify::<TaskReportNotice>(&TaskReport {
            task: task.clone(),
            state,
            landed: None,
            stopped: None,
        });
    }

    /// Sends `agent/status`, running without `exit` and exited with it.
    fn status(&self, task: &TaskId, agent: Agent, exit: Option<&Exit>) {
        let status = AgentStatus {
            task: task.clone(),
            agent: agent.binary().to_owned(),
            state: match exit {
                None => AgentState::Running,
                Some(_) => AgentState::Exited,
            },
            code: exit.and_then(|exit| exit.code),
            signal: exit.and_then(|exit| exit.signal),
            stopped: exit.and_then(|exit| exit.stopped),
            log: exit.map(|exit| exit.log.clone()).unwrap_or_default(),
        };
        self.notify::<AgentStatusNotice>(&status);
    }

    /// Sends a notification of `M` with `params` on the open connection,
    /// under the tenant the daemon enrolled in. Without an enrollment no
    /// connection can be open, and nothing is sent.
    fn notify<M: NotificationMethod>(&self, params: &M::Params) {
        let Some(tenant) = tenant(&self.state) else {
            return;
        };
        let Ok(notification) = M::notification(params) else {
            return;
        };
        let text = Envelope::new(
            Routing::new(tenant.into(), M::NAME),
            &Message::Notification(notification),
        )
        .ok()
        .and_then(|envelope| serde_json::to_string(&envelope).ok());
        if let Some(text) = text {
            // No receiver means no connection is open, and a new one gets
            // the reports again.
            let _ = self.notices.send(text);
        }
    }
}

/// The tenant of the enrollment recorded in `state`.
fn tenant(state: &Path) -> Option<String> {
    let text = std::fs::read(state.join(enroll::ENROLLMENT_FILE)).ok()?;
    serde_json::from_slice::<enroll::Enrollment>(&text)
        .ok()
        .map(|enrollment| enrollment.tenant)
}

/// The command that runs `program` for `launch` in `workspace`.
fn command(
    program: &Path,
    launch: &Launch,
    workspace: &Workspace,
    environment: &ResolvedEnvironment,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(&launch.args)
        .current_dir(&workspace.path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    for name in DAEMON_VARIABLES {
        command.env_remove(name);
    }
    environment.apply(&mut command);
    command.envs(&launch.env);
    command
}

/// Waits for the process of `task`, then reports its exit.
async fn wait(
    shared: Arc<Shared>,
    task: TaskId,
    agent: Agent,
    mut child: Child,
    stderr: ChildStderr,
    sender: watch::Sender<Option<Exit>>,
) {
    let log = Arc::new(Mutex::new(VecDeque::with_capacity(LOG_LINES)));
    let reader = tokio::spawn(read_log(stderr, Arc::clone(&log)));
    let status = child.wait().await;
    // Tools the agent started may still hold standard error open, and they
    // end with it.
    let pid = shared.lock().running.get(&task).map(|running| running.pid);
    if let Some(pid) = pid {
        let _ = signal_group(pid, libc::SIGKILL);
    }
    let _ = tokio::time::timeout(LOG_DRAIN, reader).await;

    let stopped = shared
        .lock()
        .running
        .remove(&task)
        .and_then(|running| running.stop);
    let (code, signal) = match &status {
        Ok(status) => (status.code(), status.signal()),
        Err(error) => {
            eprintln!("Cannot wait for the agent of task {task}: {error}.");
            (None, None)
        }
    };
    let log = log
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drain(..)
        .collect();
    let exit = Exit {
        code,
        signal,
        stopped,
        log,
    };
    let how = match (code, signal) {
        (Some(code), _) => format!("status {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "no status".to_owned(),
    };
    println!("The {} of task {task} exited with {how}.", agent.binary());
    shared.status(&task, agent, Some(&exit));
    match stopped {
        None | Some(AgentStop::Shutdown) => shared.report(&task, TaskState::Review),
        Some(AgentStop::Archive | AgentStop::Restart) => {}
    }
    let _ = sender.send(Some(exit));
}

/// Keeps the last [`LOG_LINES`] lines of `stderr` in `log`.
async fn read_log(stderr: ChildStderr, log: Arc<Mutex<VecDeque<String>>>) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    while let Ok(Some(line)) = lines.next_segment().await {
        let line = String::from_utf8_lossy(&line).trim_end().to_owned();
        let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(line);
    }
}

/// The exit `exit` reports, once there is one. `None` means the task that
/// waits on the process ended without one.
async fn exited(exit: &mut watch::Receiver<Option<Exit>>) -> Option<Exit> {
    exit.wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|exit| exit.clone())
}

/// Sends `signal` to the process group `pid` leads.
fn signal_group(pid: i32, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: kill(2) takes two integers and reads or writes no memory of
    // this process.
    if unsafe { libc::kill(-pid, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub mod claude;
pub mod codex;

#[cfg(test)]
mod tests;
