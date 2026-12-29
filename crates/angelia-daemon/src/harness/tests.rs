//! `harness/list` against `angelia-fake-agent`, which a link named `codex`
//! in the agent directory runs under ADR 0040.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use angelia_protocol::harness::ThinkingLevel;
use tokio::sync::broadcast;

use super::*;
use crate::repository::tests::TempDir;

/// How long a test lets the fake agent answer. The first start of a new
/// binary can be slow on a host that checks it first.
const PATIENCE: Duration = Duration::from_secs(60);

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

/// Harnesses whose agent directory holds only a `codex` link to the fake
/// agent, which replays `transcript`.
fn harnesses(temp: &TempDir, transcript: &Path) -> (Harnesses, PathBuf) {
    let agents = temp.0.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::os::unix::fs::symlink(fake_agent(), agents.join("codex")).unwrap();
    let state = temp.0.join("state");
    let supervisor = Supervisor::new(Some(agents.clone()), &state, broadcast::channel(16).0);
    let env = BTreeMap::from([(
        "ANGELIA_FAKE_AGENT_TRANSCRIPT".to_owned(),
        transcript.to_str().unwrap().to_owned(),
    )]);
    (
        Harnesses::new(supervisor, &state).with(env, PATIENCE),
        agents,
    )
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../angelia-fake-agent/transcripts/codex")
        .join(format!("{name}.toml"))
}

fn level(id: &str, description: &str) -> ThinkingLevel {
    ThinkingLevel {
        id: id.to_owned(),
        name: id.to_owned(),
        description: Some(description.to_owned()),
    }
}

#[tokio::test]
async fn codex_reports_its_models_and_levels_and_keeps_them() {
    let temp = TempDir::new();
    let (harnesses, agents) = harnesses(&temp, &fixture("model-list"));
    let listed = harnesses.list().await.harnesses;
    let agents_named: Vec<&str> = listed
        .iter()
        .map(|harness| harness.agent.as_str())
        .collect();
    assert_eq!(agents_named, ["claude", "codex"]);

    // No `claude` is in the agent directory, so Claude Code is not ready.
    let claude = &listed[0];
    assert!(!claude.ready);
    assert!(
        claude
            .error
            .as_deref()
            .unwrap()
            .contains("holds no `claude`"),
        "{claude:?}"
    );
    // Its models and modes are the daemon's own for the pinned `claude`,
    // so they are listed either way.
    assert_eq!(claude.models, crate::agent::claude::models());
    assert_eq!(claude.models.len(), 4);
    assert_eq!(claude.modes, [Mode::Build, Mode::Plan]);

    let codex = &listed[1];
    assert!(codex.ready, "{codex:?}");
    assert_eq!(codex.error, None);
    assert_eq!(codex.modes, [Mode::Build, Mode::Plan]);
    assert_eq!(
        codex.models,
        [
            HarnessModel {
                id: "gpt-5.5-codex".into(),
                name: "GPT-5.5 Codex".into(),
                description: Some("Tuned for agentic coding".into()),
                default: true,
                hidden: false,
                levels: vec![
                    level("low", "Fast answers with light reasoning"),
                    level("medium", "Balanced reasoning"),
                    level("high", "Deeper reasoning for hard problems"),
                    level("xhigh", "The most reasoning the model offers"),
                ],
                default_level: Some("medium".into()),
            },
            HarnessModel {
                id: "gpt-5.4-mini".into(),
                name: "GPT-5.4 Mini".into(),
                description: None,
                default: false,
                hidden: true,
                levels: vec![
                    level("minimal", "No reasoning summary"),
                    level("low", "Light reasoning"),
                ],
                default_level: Some("low".into()),
            },
        ]
    );

    // A second answer comes from the kept list, so it needs no process.
    std::fs::remove_file(agents.join("codex")).unwrap();
    let again = harnesses.list().await.harnesses;
    assert_eq!(again[1], *codex);
}

#[tokio::test]
async fn codex_is_not_ready_when_it_cannot_list_its_models() {
    let temp = TempDir::new();
    let transcript = temp.0.join("refused.toml");
    let steps = r#"format = 1
protocol = "codex"

[[steps]]
expect = '{"method": "initialize"}'
capture = { init_id = "/id" }

[[steps]]
emit = '{"id": "${init_id}", "result": {"codexHome": "${codex_home}", "platformFamily": "unix", "platformOs": "${platform_os}", "userAgent": "x"}}'

[[steps]]
expect = '{"method": "initialized"}'

[[steps]]
expect = '{"method": "model/list"}'
capture = { list_id = "/id" }

[[steps]]
emit = '{"id": "${list_id}", "error": {"code": -32603, "message": "not logged in"}}'
"#;
    std::fs::write(&transcript, steps).unwrap();
    let (harnesses, _) = harnesses(&temp, &transcript);
    let codex = harnesses.list().await.harnesses.remove(1);
    assert!(!codex.ready);
    assert_eq!(
        codex.error.as_deref(),
        Some("codex refused the request: not logged in")
    );
    assert!(codex.models.is_empty());
    assert_eq!(codex.modes, [Mode::Build, Mode::Plan]);
}

#[tokio::test]
async fn a_daemon_without_an_agent_directory_offers_nothing_ready() {
    let temp = TempDir::new();
    let state = temp.0.join("state");
    let supervisor = Supervisor::new(None, &state, broadcast::channel(16).0);
    let listed = Harnesses::new(supervisor, &state).list().await.harnesses;
    for harness in listed {
        assert!(!harness.ready, "{harness:?}");
        assert!(
            harness.error.as_deref().unwrap().contains("--agent-dir"),
            "{harness:?}"
        );
    }
}
