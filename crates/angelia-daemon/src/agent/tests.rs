//! The supervisor against `angelia-fake-agent`, which a link named `claude`
//! in the agent directory runs under ADR 0040, and against a shell script
//! where a test needs a process the fake agent does not play.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use angelia_protocol::environment::EnvironmentSource;
use angelia_protocol::repository::Vcs;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt as _, BufReader};

use super::*;
use crate::repository::tests::TempDir;

/// The fake agent, which cargo builds beside the daemon's tests in
/// `target/<profile>`.
fn fake_agent() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().and_then(Path::parent).unwrap();
    let path = profile.join("angelia-fake-agent");
    assert!(
        path.exists(),
        "{} is missing, so build it with `cargo build -p angelia-fake-agent`",
        path.display()
    );
    path
}

/// A daemon with an enrollment, an agent directory and the workspace of
/// task `ta-1`.
struct Setup {
    temp: TempDir,
    agents: PathBuf,
    workspace: Workspace,
    notices: broadcast::Receiver<String>,
    supervisor: Supervisor,
}

impl Setup {
    fn new() -> Self {
        let temp = TempDir::new();
        let state = temp.dir("state");
        let enrollment =
            json!({"coordinator": "http://127.0.0.1:1/", "daemon_id": "d-1", "tenant": "default"});
        std::fs::write(state.join(enroll::ENROLLMENT_FILE), enrollment.to_string()).unwrap();
        let agents = temp.dir("agents");
        std::os::unix::fs::symlink(fake_agent(), agents.join("claude")).unwrap();
        let workspace = Workspace {
            task: "ta-1".into(),
            repository: "re-1".into(),
            vcs: Vcs::Git,
            path: temp.dir("workspace").to_str().unwrap().to_owned(),
            base: "0".repeat(40),
        };
        let (sender, notices) = broadcast::channel(64);
        let supervisor = Supervisor::new(Some(agents.clone()), &state, sender)
            .with_grace(Duration::from_millis(300));
        Self {
            temp,
            agents,
            workspace,
            notices,
            supervisor,
        }
    }

    /// Writes a transcript and returns its path.
    fn transcript(&self, name: &str, steps: &str) -> String {
        let path = self.temp.0.join(format!("{name}.toml"));
        std::fs::write(&path, format!("format = 1\nprotocol = \"claude\"\n{steps}")).unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// Writes a shell script named `binary` into the agent directory.
    fn script(&self, binary: &str, text: &str) {
        let path = self.agents.join(binary);
        std::fs::write(&path, format!("#!/bin/sh\n{text}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn start(&self, launch: &Launch) -> Result<AgentIo, AgentError> {
        self.supervisor
            .start(launch, &self.workspace, &environment())
    }

    /// The notifications sent so far, as method and params.
    fn sent(&mut self) -> Vec<(String, Value)> {
        let mut sent = Vec::new();
        while let Ok(text) = self.notices.try_recv() {
            let envelope: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                envelope["routing"],
                json!({"tenant": "default", "kind": envelope["payload"]["method"]}),
                "{envelope}"
            );
            sent.push((
                envelope["payload"]["method"].as_str().unwrap().to_owned(),
                envelope["payload"]["params"].clone(),
            ));
        }
        sent
    }
}

/// A devShell environment that sets one variable.
fn environment() -> ResolvedEnvironment {
    ResolvedEnvironment {
        source: EnvironmentSource::Flake,
        set: BTreeMap::from([("ANGELIA_TEST_SHELL".to_owned(), "devshell".to_owned())]),
        unset: BTreeSet::new(),
    }
}

/// `claude` in stream-json mode with the transcript at `transcript`.
fn claude(transcript: &str) -> Launch {
    Launch {
        agent: Agent::Claude,
        args: [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "manual",
        ]
        .map(str::to_owned)
        .to_vec(),
        env: BTreeMap::from([
            (
                "ANGELIA_FAKE_AGENT_TRANSCRIPT".to_owned(),
                transcript.to_owned(),
            ),
            ("ANGELIA_TEST_ADAPTER".to_owned(), "adapter".to_owned()),
        ]),
    }
}

fn report(state: &str) -> (String, Value) {
    (
        "task/report".to_owned(),
        json!({"task": "ta-1", "state": state}),
    )
}

fn running(agent: &str) -> (String, Value) {
    (
        "agent/status".to_owned(),
        json!({"task": "ta-1", "agent": agent, "state": "running"}),
    )
}

async fn line(stdout: &mut BufReader<ChildStdout>) -> Value {
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(10), stdout.read_line(&mut text))
        .await
        .expect("the agent writes a line")
        .unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.trim().to_owned()))
}

#[tokio::test]
async fn an_agent_runs_in_its_workspace_and_its_exit_moves_the_task_to_review() {
    let mut setup = Setup::new();
    let transcript = setup.transcript(
        "turn",
        r#"
[[steps]]
expect = '{"type": "user", "message": {"role": "user"}}'

[[steps]]
emit = '{"type": "system", "subtype": "init", "cwd": "${cwd}", "shell": "${env.ANGELIA_TEST_SHELL}", "adapter": "${env.ANGELIA_TEST_ADAPTER}"}'

[[steps]]
stderr = "turn done"
"#,
    );
    let mut io = setup.start(&claude(&transcript)).unwrap();
    assert!(setup.supervisor.is_running(&"ta-1".into()));
    assert_eq!(setup.sent(), [running("claude"), report("running")]);

    let prompt = json!({"type": "user", "message": {"role": "user", "content": "hello"}});
    io.stdin
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    let mut stdout = BufReader::new(io.stdout);
    let init = line(&mut stdout).await;
    assert_eq!(init["cwd"], setup.workspace.path.as_str(), "{init}");
    assert_eq!(init["shell"], "devshell", "{init}");
    assert_eq!(init["adapter"], "adapter", "{init}");

    // An adapter reports the states it sees, such as an open approval.
    setup.supervisor.report(&"ta-1".into(), TaskState::Waiting);
    assert_eq!(setup.sent(), [report("waiting")]);

    // Closing standard input ends the session, and the fake agent exits 0.
    drop(io.stdin);
    let exit = tokio::time::timeout(Duration::from_secs(10), exited(&mut io.exit))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        exit,
        Exit {
            code: Some(0),
            signal: None,
            stopped: None,
            log: vec!["turn done".to_owned()],
        }
    );
    assert!(!setup.supervisor.is_running(&"ta-1".into()));
    assert_eq!(
        setup.sent(),
        [
            (
                "agent/status".to_owned(),
                json!({"task": "ta-1", "agent": "claude", "state": "exited", "code": 0, "log": ["turn done"]})
            ),
            report("review"),
        ]
    );

    // A new connection hears the last report again.
    setup.supervisor.report_again();
    assert_eq!(setup.sent(), [report("review")]);
}

#[tokio::test]
async fn a_failing_agent_reports_its_status_and_last_lines() {
    let mut setup = Setup::new();
    let transcript = setup.transcript("unused", "[[steps]]\nend = 0\n");
    let mut launch = claude(&transcript);
    // Without `--verbose` the vendor binary exits 1 with its own message.
    launch.args.retain(|arg| arg != "--verbose");
    let mut io = setup.start(&launch).unwrap();
    let exit = io.exited().await.unwrap();
    assert_eq!(exit.code, Some(1));
    assert!(
        exit.log
            .iter()
            .any(|line| line.contains("requires --verbose")),
        "{exit:?}"
    );
    let sent = setup.sent();
    assert_eq!(sent.last(), Some(&report("review")), "{sent:?}");
}

#[tokio::test]
async fn the_daemon_interrupts_restarts_stops_and_archives_an_agent() {
    let mut setup = Setup::new();
    let transcript = setup.transcript(
        "interrupt",
        r#"
[[steps]]
emit = '{"type": "system", "subtype": "ready"}'

[[steps]]
signal = "SIGINT"

[[steps]]
emit = '{"type": "result", "subtype": "interrupted"}'

[[steps]]
signal = "SIGINT"
"#,
    );
    let task = TaskId::from("ta-1");
    let io = setup.start(&claude(&transcript)).unwrap();
    assert!(matches!(
        setup.start(&claude(&transcript)),
        Err(AgentError::Running(_))
    ));
    let mut stdout = BufReader::new(io.stdout);
    // The fake agent handles signals once it writes its first line.
    assert_eq!(line(&mut stdout).await["subtype"], "ready");
    setup.supervisor.interrupt(&task).unwrap();
    assert_eq!(line(&mut stdout).await["subtype"], "interrupted");

    // A restart reports no state, since the task keeps running.
    let exit = setup
        .supervisor
        .stop(&task, AgentStop::Restart)
        .await
        .unwrap();
    assert_eq!(
        (exit.code, exit.stopped),
        (Some(143), Some(AgentStop::Restart))
    );
    let sent = setup.sent();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[2].1["stopped"], "restart");

    // A shutdown moves the task to review.
    let _io = setup.start(&claude(&transcript)).unwrap();
    let exit = setup
        .supervisor
        .stop(&task, AgentStop::Shutdown)
        .await
        .unwrap();
    assert_eq!(exit.stopped, Some(AgentStop::Shutdown));
    assert_eq!(setup.sent().last(), Some(&report("review")));

    // An archive reports nothing and forgets the task.
    let _io = setup.start(&claude(&transcript)).unwrap();
    setup.sent();
    setup.supervisor.archived(&task).await;
    let sent = setup.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1["stopped"], "archive");
    setup.supervisor.report_again();
    assert_eq!(setup.sent(), []);

    assert!(matches!(
        setup.supervisor.interrupt(&task),
        Err(AgentError::NotRunning(_))
    ));
    assert_eq!(
        setup.supervisor.stop(&task, AgentStop::Shutdown).await,
        None
    );
}

#[tokio::test]
async fn an_agent_that_ignores_sigterm_gets_sigkill_with_its_tools() {
    let mut setup = Setup::new();
    // `sleep 600` inherits the ignored SIGTERM, so only SIGKILL to the
    // group ends it.
    setup.script(
        "codex",
        "trap '' TERM\nsleep 600 &\necho $!\nwhile :; do sleep 1; done\n",
    );
    let launch = Launch {
        agent: Agent::Codex,
        args: vec!["app-server".to_owned()],
        env: BTreeMap::new(),
    };
    let io = setup.start(&launch).unwrap();
    let mut stdout = BufReader::new(io.stdout);
    let tool = line(&mut stdout).await.as_i64().unwrap() as i32;

    setup.supervisor.shutdown().await;
    let sent = setup.sent();
    assert_eq!(sent[0], running("codex"));
    assert_eq!(sent[2].1["signal"], libc::SIGKILL, "{sent:?}");
    assert_eq!(sent[2].1["stopped"], "shutdown", "{sent:?}");
    assert_eq!(sent[3], report("review"));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    // SAFETY: kill(2) with signal 0 only checks that the process exists.
    while unsafe { libc::kill(tool, 0) } == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the tool {tool} outlived its agent"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn refused_starts_report_nothing() {
    let mut setup = Setup::new();
    let transcript = setup.transcript("unused", "[[steps]]\nend = 0\n");
    let mut skipping = claude(&transcript);
    skipping
        .args
        .push("--dangerously-skip-permissions".to_owned());
    let error = setup.start(&skipping).err().unwrap();
    assert!(matches!(error, AgentError::Unsandboxed { .. }), "{error}");
    assert_eq!(error.to_error_object().code, error_code::AGENT_REFUSED);

    let codex = Launch {
        agent: Agent::Codex,
        args: vec!["app-server".to_owned()],
        env: BTreeMap::new(),
    };
    assert!(matches!(
        setup.start(&codex),
        Err(AgentError::Missing {
            binary: "codex",
            ..
        })
    ));

    let state = setup.temp.0.join("state");
    for (dir, refused) in [
        (None, "this daemon has no agent directory"),
        (Some(PathBuf::from("agents")), "is not absolute"),
    ] {
        let supervisor = Supervisor::new(dir, &state, broadcast::channel(1).0);
        let error = supervisor
            .start(&claude(&transcript), &setup.workspace, &environment())
            .err()
            .unwrap();
        assert!(error.to_string().contains(refused), "{error}");
    }
    assert_eq!(setup.sent(), []);
}

#[test]
fn flags_that_skip_approvals_are_refused() {
    let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let mode = ["--permission-mode", "manual"];
    for refused in [
        &[
            "--dangerously-skip-permissions",
            "--permission-mode",
            "manual",
        ][..],
        &[
            "--allow-dangerously-skip-permissions",
            "--permission-mode=plan",
        ],
        &["--permission-mode", "bypassPermissions"],
        &["--permission-mode=acceptEdits"],
        &["--permission-mode", "auto"],
        &[
            "--permission-mode",
            "manual",
            "--permission-mode",
            "dontAsk",
        ],
        &["-p", "--verbose"],
    ] {
        assert!(
            Agent::Claude.refusal(&args(refused)).is_some(),
            "{refused:?}"
        );
    }
    for allowed in [&mode[..], &["--permission-mode=plan", "--model", "auto"]] {
        assert_eq!(Agent::Claude.refusal(&args(allowed)), None, "{allowed:?}");
    }

    for refused in [
        &["--dangerously-bypass-approvals-and-sandbox", "app-server"][..],
        &["--approve-for-me", "app-server"],
        &["-a", "never", "app-server"],
        &["--ask-for-approval=never", "app-server"],
        &["-s", "danger-full-access", "app-server"],
        &["--sandbox", "danger-full-access", "app-server"],
        &["app-server", "-c", "approval_policy=\"never\""],
        &[
            "app-server",
            "--config",
            "sandbox_mode='danger-full-access'",
        ],
        &["app-server", "-capproval_policy=never"],
    ] {
        assert!(
            Agent::Codex.refusal(&args(refused)).is_some(),
            "{refused:?}"
        );
    }
    for allowed in [
        &["app-server"][..],
        &["app-server", "--listen", "stdio://"],
        &["-a", "on-request", "app-server", "-c", "model=\"o4\""],
        &["app-server", "-c", "approval_policy=on-request"],
    ] {
        assert_eq!(Agent::Codex.refusal(&args(allowed)), None, "{allowed:?}");
    }
}

#[test]
fn the_daemon_variables_never_reach_an_agent() {
    let launch = Launch {
        agent: Agent::Codex,
        args: Vec::new(),
        env: BTreeMap::new(),
    };
    let workspace = Workspace {
        task: "ta-1".into(),
        repository: "re-1".into(),
        vcs: Vcs::Git,
        path: "/srv/ws".to_owned(),
        base: "0".repeat(40),
    };
    let command = command(Path::new("/bin/codex"), &launch, &workspace, &environment());
    let removed: Vec<String> = command
        .as_std()
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    for name in DAEMON_VARIABLES {
        assert!(removed.iter().any(|removed| removed == name), "{name}");
    }
    assert_eq!(
        command.as_std().get_current_dir(),
        Some(Path::new("/srv/ws"))
    );
}
