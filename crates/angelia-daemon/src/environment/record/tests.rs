use std::os::unix::fs::PermissionsExt as _;

use angelia_protocol::environment::{EnvironmentState, EnvrcApprovalRequest, FlakeShell};

use super::*;
use crate::repository::tests::TempDir;

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

const SHELL: &str = "devShells.x86_64-linux.default";

fn building(task: &str, log: &[&str]) -> EnvironmentStatus {
    EnvironmentStatus {
        task: task.into(),
        source: EnvironmentSource::Flake,
        state: EnvironmentState::Building,
        shell: SHELL.into(),
        log: log.iter().map(|line| (*line).to_owned()).collect(),
        error: None,
    }
}

fn flake(task: &str) -> Environment {
    Environment {
        task: task.into(),
        source: EnvironmentSource::Flake,
        set: vec!["PATH".into()],
        unset: Vec::new(),
        flake: Some(FlakeShell {
            shell: SHELL.into(),
            lock: Some("b".repeat(64)),
            lock_drift: false,
            cache_hit: false,
            build_ms: 1200,
        }),
    }
}

fn unapproved(task: &str) -> EnvironmentError {
    EnvironmentError::Unapproved(Box::new(EnvrcApprovalRequest {
        task: task.into(),
        repository: "re-1".into(),
        path: format!("/state/workspaces/{task}/.envrc"),
        sha256: "a".repeat(64),
        content: "export GREETING=hello\n".into(),
    }))
}

#[test]
fn a_build_shows_until_its_outcome_replaces_it() {
    let temp = TempDir::new();
    let state = temp.0.join("state");
    let records = Records::load(&state).unwrap();
    assert_eq!(records.list(), Vec::new());

    records.status(&building("ta-1", &["evaluating flake"]));
    let listed = records.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].phase, EnvironmentPhase::Building);
    assert_eq!(listed[0].shell.as_deref(), Some(SHELL));
    assert_eq!(listed[0].log, ["evaluating flake"]);
    // A build that has not ended is not written.
    assert!(!state.join(FILE).exists());

    // The ready status ends the build, and the outcome that follows it
    // replaces the record.
    let mut ready = building("ta-1", &["building 1 derivation"]);
    ready.state = EnvironmentState::Ready;
    records.status(&ready);
    assert_eq!(records.list()[0].log, ["building 1 derivation"]);

    let environment = flake("ta-1");
    let record = block_on(records.settle(&"ta-1".into(), Ok(&environment))).unwrap();
    assert_eq!(record.phase, EnvironmentPhase::Ready);
    assert_eq!(record.source, Some(EnvironmentSource::Flake));
    assert_eq!(record.shell.as_deref(), Some(SHELL));
    assert_eq!(record.log, ["building 1 derivation"]);
    assert_eq!(record.environment.as_ref(), Some(&environment));
    assert_eq!(records.list(), [record]);
    let mode = std::fs::metadata(state.join(FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn each_refusal_leaves_its_phase() {
    let temp = TempDir::new();
    let records = Records::load(&temp.0.join("state")).unwrap();

    let record = block_on(records.settle(&"ta-1".into(), Err(&unapproved("ta-1")))).unwrap();
    assert_eq!(record.phase, EnvironmentPhase::Approval);
    assert_eq!(record.source, Some(EnvironmentSource::Envrc));
    let approval = record.approval.expect("the record holds the request");
    assert_eq!(approval.sha256, "a".repeat(64));
    assert_eq!(approval.content, "export GREETING=hello\n");

    records.status(&building("ta-2", &["evaluating flake"]));
    let failed = EnvironmentError::Build(Box::new(EnvironmentStatus {
        state: EnvironmentState::Failed,
        log: vec!["error: attribute 'missing' missing".into()],
        error: Some("nix exited with status 1".into()),
        ..building("ta-2", &[])
    }));
    let record = block_on(records.settle(&"ta-2".into(), Err(&failed))).unwrap();
    assert_eq!(record.phase, EnvironmentPhase::Failed);
    assert_eq!(record.source, Some(EnvironmentSource::Flake));
    assert_eq!(record.log, ["error: attribute 'missing' missing"]);
    assert_eq!(record.error.as_deref(), Some("nix exited with status 1"));

    let refused = EnvironmentError::Refused("the .envrc is not UTF-8".into());
    let record = block_on(records.settle(&"ta-3".into(), Err(&refused))).unwrap();
    assert_eq!(record.phase, EnvironmentPhase::Failed);
    assert_eq!(record.source, None);
    assert_eq!(record.error.as_deref(), Some("the .envrc is not UTF-8"));

    // An error of the daemon's own state says nothing of the environment.
    records.status(&building("ta-4", &[]));
    let state = EnvironmentError::State(EnrollError::State {
        path: "/state".into(),
        source: std::io::Error::other("disk full"),
    });
    assert_eq!(block_on(records.settle(&"ta-4".into(), Err(&state))), None);
    let tasks: Vec<_> = records
        .list()
        .into_iter()
        .map(|record| record.task)
        .collect();
    assert_eq!(tasks, ["ta-1", "ta-2", "ta-3"].map(TaskId::from));
}

#[test]
fn the_outcomes_outlive_a_restart_and_a_removal_forgets_one() {
    let temp = TempDir::new();
    let state = temp.0.join("state");
    let records = Records::load(&state).unwrap();
    let environment = flake("ta-1");
    block_on(records.settle(&"ta-1".into(), Ok(&environment)));
    block_on(records.settle(&"ta-2".into(), Err(&unapproved("ta-2"))));
    records.status(&building("ta-1", &["building again"]));
    let before = records.list();
    assert_eq!(before[0].phase, EnvironmentPhase::Building);

    // A restart ends the build, so the outcome before it comes back.
    let restarted = Records::load(&state).unwrap();
    let after = restarted.list();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].phase, EnvironmentPhase::Ready);
    assert_eq!(after[0].environment.as_ref(), Some(&environment));
    assert_eq!(after[1], before[1]);

    block_on(restarted.forget(&"ta-2".into())).unwrap();
    block_on(restarted.forget(&"ta-9".into())).unwrap();
    let tasks: Vec<_> = Records::load(&state)
        .unwrap()
        .list()
        .into_iter()
        .map(|record| record.task)
        .collect();
    assert_eq!(tasks, [TaskId::from("ta-1")]);
}
