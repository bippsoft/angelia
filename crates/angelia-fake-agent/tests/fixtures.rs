//! Checks that the fixture set covers every Item kind of the protocol and
//! that every fixture loads.

mod support;

use std::collections::BTreeSet;
use std::process::{Command, Stdio};

use support::{BIN, item_kinds};

fn fixtures(protocol: &str) -> Vec<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("transcripts")
        .join(protocol);
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn every_item_kind_has_a_fixture_in_each_protocol() {
    let kinds = item_kinds();
    assert!(kinds.contains("ask_form") && kinds.len() >= 8, "{kinds:?}");
    for protocol in ["claude", "codex"] {
        let covered: BTreeSet<String> = fixtures(protocol)
            .iter()
            .flat_map(|name| support::covers(protocol, name))
            .collect();
        assert_eq!(covered, kinds, "{protocol} fixtures");
    }
}

#[test]
fn every_fixture_loads() {
    for protocol in ["claude", "codex"] {
        for name in fixtures(protocol) {
            let mut command = Command::new(BIN);
            command
                .args(["--fake-protocol", protocol, "--fake-transcript"])
                .arg(support::fixture(protocol, &name));
            if protocol == "claude" {
                command.args([
                    "-p",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                ]);
            } else {
                command.arg("app-server");
            }
            // With no input the first expect step fails, which shows the
            // transcript itself loaded.
            let output = command.stdin(Stdio::null()).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(3), "{protocol}/{name}: {stderr}");
            assert!(stderr.contains("step 1"), "{protocol}/{name}: {stderr}");
        }
    }
}

#[test]
fn failing_and_interrupted_turns_exist_in_each_protocol() {
    for (protocol, failing, interrupted) in [
        ("claude", "api-error", "interrupt"),
        ("codex", "failed-turn", "interrupted-turn"),
    ] {
        let names = fixtures(protocol);
        assert!(names.contains(&failing.to_owned()) && names.contains(&interrupted.to_owned()));
    }
}
