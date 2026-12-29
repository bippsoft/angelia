//! Drives every Claude Code fixture through `angelia-fake-agent` as the
//! daemon would, and checks the output against the stream-json
//! specification.

mod support;

use std::process::Command;

use serde_json::{Value, json};
use support::{Agent, BIN, ClaudeFlags, Finished, Report, TempDir, check_claude, covers, fixture};

const ALL: ClaudeFlags = ClaudeFlags {
    partial: true,
    replay: true,
};
const PLAIN: ClaudeFlags = ClaudeFlags {
    partial: false,
    replay: false,
};
const FULL: &[&str] = &["--include-partial-messages", "--replay-user-messages"];

fn is_result(line: &Value) -> bool {
    line["type"] == "result"
}

/// Sends one prompt, closes stdin and collects the run.
fn one_turn(name: &str, prompt: &str) -> Finished {
    let mut agent = Agent::claude(&fixture("claude", name), FULL);
    agent.prompt(prompt);
    agent.close_stdin();
    agent.finish()
}

fn tool_result<'a>(run: &'a Finished, id: &str) -> &'a Value {
    run.lines
        .iter()
        .find(|line| line["message"]["content"][0]["tool_use_id"] == id)
        .unwrap_or_else(|| panic!("no tool_result for {id}"))
}

fn last_result(report: &Report) -> &Value {
    report.turns.last().expect("no result line")
}

#[test]
fn text_turn_streams_two_turns() {
    let mut agent = Agent::claude(&fixture("claude", "text-turn"), FULL);
    agent.prompt("What does this repository do?");
    agent.read_until(is_result);
    agent.send(json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": "Thanks."}]},
        "parent_tool_use_id": null,
    }));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "text-turn"));
    assert_eq!(report.turns.len(), 2);
    let inits = run
        .lines
        .iter()
        .filter(|line| line["subtype"] == "init")
        .count();
    assert_eq!(inits, 2, "each turn opens with init");
    let cost = |turn: &Value| {
        turn["modelUsage"]["claude-opus-5-6"]["costUSD"]
            .as_f64()
            .unwrap()
    };
    assert!(
        cost(&report.turns[1]) > cost(&report.turns[0]),
        "modelUsage is cumulative"
    );

    // The replay keeps the uuid the daemon sent, and the result echoes it.
    let sent_uuid = &run.sent[0]["uuid"];
    let replay = run
        .lines
        .iter()
        .find(|line| line["isReplay"] == true)
        .unwrap();
    assert_eq!(&replay["uuid"], sent_uuid);
    assert_eq!(&report.turns[0]["user_message_uuid"], sent_uuid);
    let second = run
        .lines
        .iter()
        .filter(|line| line["isReplay"] == true)
        .nth(1)
        .unwrap();
    assert_eq!(second["message"]["content"][0]["text"], "Thanks.");
}

#[test]
fn text_turn_without_partial_messages_or_replay() {
    let mut agent = Agent::claude(&fixture("claude", "text-turn"), &[]);
    agent.prompt("What does this repository do?");
    agent.read_until(is_result);
    agent.prompt("Thanks.");
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report = check_claude(&run, &PLAIN);
    assert_eq!(report.kinds, covers("claude", "text-turn"));
    assert!(run.lines.iter().all(|line| line["type"] != "stream_event"));
    assert!(run.lines.iter().all(|line| line.get("isReplay").is_none()));
}

#[test]
fn bash_allowed_runs_and_a_second_call_exits_non_zero() {
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    let call = agent.next_call();
    assert_eq!(call["params"]["arguments"]["tool_name"], "Bash");
    agent.server().allow(&call);
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "bash-approval"));
    assert_eq!(last_result(&report)["is_error"], false);
    assert_eq!(
        tool_result(&run, "toolu_01ls")["message"]["content"][0]["content"],
        "README.md\nsrc"
    );
    let failed = &tool_result(&run, "toolu_02ls")["message"]["content"][0];
    assert_eq!(failed["is_error"], true);
    assert!(
        failed["content"]
            .as_str()
            .unwrap()
            .starts_with("Exit code 2\n")
    );
}

#[test]
fn bash_denied_continues_the_turn() {
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    let call = agent.next_call();
    agent.server().answer(
        &call,
        json!({"behavior": "deny", "message": "Not in this workspace."}),
    );
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    let refused = &tool_result(&run, "toolu_01ls")["message"]["content"][0];
    assert_eq!(refused["is_error"], true);
    assert_eq!(refused["content"], "Not in this workspace.");
    let result = last_result(&report);
    assert_eq!(result["terminal_reason"], "completed");
    assert_eq!(result["permission_denials"][0]["tool_use_id"], "toolu_01ls");
}

#[test]
fn plan_only_reports_the_flags_and_takes_a_declined_write() {
    let mut flags = FULL.to_vec();
    flags.extend([
        "--permission-mode",
        "plan",
        "--model=claude-sonnet-5-6",
        "--disallowedTools=Write,Edit,MultiEdit,NotebookEdit,ExitPlanMode",
    ]);
    let mut agent = Agent::claude(&fixture("claude", "plan-only"), &flags);
    agent.prompt("Plan a notes file.");
    let call = agent.next_call();
    assert_eq!(call["params"]["arguments"]["tool_name"], "Write");
    agent.server().answer(
        &call,
        json!({"behavior": "deny", "message": "Plan only permits no file changes."}),
    );
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "plan-only"));
    let init = run
        .lines
        .iter()
        .find(|line| line["subtype"] == "init")
        .unwrap();
    assert_eq!(init["permissionMode"], "plan");
    assert_eq!(init["model"], "claude-sonnet-5-6");
    let refused = &tool_result(&run, "toolu_01plan")["message"]["content"][0];
    assert_eq!(refused["is_error"], true);
    assert_eq!(last_result(&report)["terminal_reason"], "completed");
}

#[test]
fn the_default_mode_is_reported_as_default() {
    let mut flags = FULL.to_vec();
    flags.extend(["--permission-mode", "manual"]);
    let mut agent = Agent::claude(&fixture("claude", "plan-only"), &flags);
    agent.prompt("Plan a notes file.");
    let call = agent.next_call();
    agent
        .server()
        .answer(&call, json!({"behavior": "deny", "message": "Not now."}));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let init = run
        .lines
        .iter()
        .find(|line| line["subtype"] == "init")
        .unwrap();
    assert_eq!(init["permissionMode"], "default");
    assert_eq!(init["model"], "claude-opus-5-6");
}

#[test]
fn bash_denied_with_interrupt_stops_the_turn() {
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    let call = agent.next_call();
    agent.server().answer(
        &call,
        json!({"behavior": "deny", "message": "Stop.", "interrupt": true}),
    );
    agent.read_until(is_result);
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(1), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    let result = last_result(&report);
    assert_eq!(result["subtype"], "error_during_execution");
    assert_eq!(result["terminal_reason"], "aborted_tools");
    assert!(
        run.lines
            .iter()
            .any(|line| line["message"]["content"][0]["text"]
                == "[Request interrupted by user for tool use]")
    );
}

#[test]
fn bash_with_an_unreadable_reply_is_refused() {
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    let call = agent.next_call();
    agent.server().answer_text(&call, "yes please");
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    check_claude(&run, &ALL);
    assert_eq!(
        tool_result(&run, "toolu_01ls")["tool_result_meta"][0]["permission_decision"]["source"],
        "config"
    );
}

#[test]
fn bash_without_an_answer_ends_on_sigint() {
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    agent.next_call();
    agent.signal("INT");
    // stdin stays open, and the process still exits.
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report = check_claude(&run, &ALL);
    assert_eq!(last_result(&report)["is_error"], true);
    assert!(report.kinds.contains("approval"));
}

#[test]
fn write_and_edit_are_approved() {
    let mut agent = Agent::claude(&fixture("claude", "write-edit"), FULL);
    agent.prompt("Create notes.md, then retitle it.");
    for tool in ["Write", "Edit"] {
        let call = agent.next_call();
        assert_eq!(call["params"]["arguments"]["tool_name"], tool);
        agent.server().allow(&call);
    }
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "write-edit"));
    let created = &tool_result(&run, "toolu_01write")["tool_use_result"];
    assert_eq!(created["type"], "create");
    assert!(created["originalFile"].is_null());
    let edited = &tool_result(&run, "toolu_02edit")["tool_use_result"];
    let hunk = &edited["structuredPatch"][0];
    for field in ["oldStart", "oldLines", "newStart", "newLines"] {
        assert!(hunk[field].is_u64(), "hunk without {field}");
    }
    for line in hunk["lines"].as_array().unwrap() {
        assert!(matches!(
            line.as_str().unwrap().chars().next(),
            Some(' ' | '-' | '+')
        ));
    }
}

#[test]
fn edit_denied_fails_the_diff() {
    let mut agent = Agent::claude(&fixture("claude", "write-edit"), FULL);
    agent.prompt("Create notes.md, then retitle it.");
    let write = agent.next_call();
    agent.server().allow(&write);
    let edit = agent.next_call();
    agent.server().answer(
        &edit,
        json!({"behavior": "deny", "message": "Keep the title."}),
    );
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    check_claude(&run, &ALL);
    assert_eq!(
        tool_result(&run, "toolu_02edit")["message"]["content"][0]["is_error"],
        true
    );
}

#[test]
fn todo_write_replaces_the_list() {
    let run = one_turn("todo-write", "Plan the release.");
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "todo-write"));
    let second = &tool_result(&run, "toolu_02todo")["tool_use_result"];
    assert_eq!(second["oldTodos"][0]["status"], "in_progress");
    assert_eq!(second["newTodos"][0]["status"], "completed");
    assert!(run.calls.is_empty(), "TodoWrite needs no prompt");
}

#[test]
fn task_tools_create_and_update() {
    let run = one_turn("task-tools", "Track the migration as a task.");
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "task-tools"));
    assert_eq!(
        tool_result(&run, "toolu_01task")["tool_use_result"]["task"]["id"],
        "1"
    );
    let update = &tool_result(&run, "toolu_03task")["tool_use_result"];
    assert_eq!(
        update["statusChange"],
        json!({"from": "in_progress", "to": "completed"})
    );
}

#[test]
fn ask_user_question_is_answered_through_the_prompt_tool() {
    let mut agent = Agent::claude(&fixture("claude", "ask-user-question"), FULL);
    agent.prompt("Set up storage for the service.");
    let call = agent.next_call();
    let input = &call["params"]["arguments"]["input"];
    let question = input["questions"][0]["question"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut updated = input.clone();
    updated["answers"] = json!({ question.clone(): "Postgres" });
    agent
        .server()
        .answer(&call, json!({"behavior": "allow", "updatedInput": updated}));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "ask-user-question"));
    assert_eq!(
        tool_result(&run, "toolu_01ask")["tool_use_result"]["answers"][&question],
        "Postgres"
    );
    assert_eq!(
        last_result(&report)["result"],
        "The service will use Postgres."
    );
}

#[test]
fn ask_user_question_denied_or_unanswered() {
    let mut agent = Agent::claude(&fixture("claude", "ask-user-question"), FULL);
    agent.prompt("Set up storage for the service.");
    let call = agent.next_call();
    agent
        .server()
        .answer(&call, json!({"behavior": "deny", "message": "Skip this."}));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    check_claude(&run, &ALL);

    let mut agent = Agent::claude(&fixture("claude", "ask-user-question"), FULL);
    agent.prompt("Set up storage for the service.");
    agent.next_call();
    agent.signal("INT");
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let report = check_claude(&run, &ALL);
    assert_eq!(last_result(&report)["terminal_reason"], "aborted_tools");
}

#[test]
fn ask_user_question_denied_with_interrupt_stops_the_turn() {
    let mut agent = Agent::claude(&fixture("claude", "ask-user-question"), FULL);
    agent.prompt("Set up storage for the service.");
    let call = agent.next_call();
    agent.server().answer(
        &call,
        json!({"behavior": "deny", "message": "No answer arrived in time, so the turn stops.", "interrupt": true}),
    );
    agent.read_until(is_result);
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(1), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    let result = last_result(&report);
    assert_eq!(result["subtype"], "error_during_execution");
    assert_eq!(result["terminal_reason"], "aborted_tools");
}

#[test]
fn api_error_fails_the_turn() {
    let run = one_turn("api-error", "Summarize the open issues.");
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "api-error"));
    let result = last_result(&report);
    assert_eq!(result["subtype"], "success");
    assert_eq!(result["is_error"], true);
    assert_eq!(result["terminal_reason"], "api_error");
}

#[test]
fn sigint_interrupts_a_streaming_reply() {
    let mut agent = Agent::claude(&fixture("claude", "interrupt"), FULL);
    agent.prompt("Write a long story.");
    agent.read_until(|line| line["event"]["delta"]["type"] == "text_delta");
    agent.signal("INT");
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);

    let report = check_claude(&run, &ALL);
    assert_eq!(report.kinds, covers("claude", "interrupt"));
    let aborted = run
        .lines
        .iter()
        .find(|line| line["aborted"] == true)
        .unwrap();
    assert_eq!(aborted["message"]["content"][0]["text"], "Once upon a time");
    assert_eq!(last_result(&report)["terminal_reason"], "aborted_streaming");
}

#[test]
fn sigterm_exits_143_without_a_result() {
    let mut agent = Agent::claude(&fixture("claude", "interrupt"), &[]);
    agent.prompt("Write a long story.");
    agent.read_until(|line| line["subtype"] == "status");
    agent.signal("TERM");
    let run = agent.finish();
    assert_eq!(run.code, Some(143));
    assert!(run.lines.iter().all(|line| line["type"] != "result"));
}

#[test]
fn mcp_handshake_follows_the_spec() {
    // The permission server sees the handshake in order, before any prompt.
    let mut agent = Agent::claude(&fixture("claude", "bash-approval"), FULL);
    agent.prompt("List the files in the workspace.");
    let call = agent.next_call();
    let log = agent.server().log.lock().unwrap().clone();
    let methods: Vec<&str> = log
        .iter()
        .map(|message| message["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "server/discover",
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call"
        ]
    );
    assert!(log[0]["id"].is_string());
    assert_eq!(log[1]["params"]["protocolVersion"], "2025-11-25");
    assert!(log[1]["params"]["capabilities"].get("roots").is_some());
    agent.server().allow(&call);
    agent.close_stdin();
    assert_eq!(agent.finish().code, Some(0));
}

#[test]
fn missing_verbose_stops_before_reading_input() {
    let output = Command::new(BIN)
        .args(["--fake-protocol", "claude", "--fake-transcript"])
        .arg(fixture("claude", "todo-write"))
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--verbose"));
}

#[test]
fn malformed_input_and_wrong_roles_exit_1() {
    for line in [
        "{not json",
        r#"{"type": "user", "message": {"role": "assistant", "content": "hi"}}"#,
    ] {
        let mut agent = Agent::claude(&fixture("claude", "todo-write"), FULL);
        agent.send_line(r#"{"type": "keep_alive"}"#);
        agent.send_line(line);
        let run = agent.finish();
        assert_eq!(run.code, Some(1), "{line}: {}", run.stderr);
        assert!(run.lines.is_empty());
    }
}

#[test]
fn unexpected_prompt_is_a_mismatch() {
    let run = one_turn("todo-write", "Something else.");
    assert_eq!(run.code, Some(3));
    assert!(run.stderr.contains("transcript mismatch"), "{}", run.stderr);
}

#[test]
fn missing_prompt_tool_fails_at_the_first_prompt() {
    let mut command = Command::new(BIN);
    command
        .args(["--fake-protocol", "claude", "--fake-transcript"])
        .arg(fixture("claude", "bash-approval"))
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .args(["--permission-prompt-tool", "mcp__angelia__approve"]);
    let mut agent = Agent::spawn(command, TempDir::new(), None);
    agent.prompt("List the files in the workspace.");
    let run = agent.finish();
    assert_eq!(run.code, Some(1));
    assert!(
        run.stderr.contains("mcp__angelia__approve"),
        "{}",
        run.stderr
    );
    assert!(run.lines.iter().any(|line| line["type"] == "assistant"));
}

#[test]
fn invoked_as_claude_through_a_link() {
    let dir = TempDir::new();
    let link = dir.0.join("claude");
    std::os::unix::fs::symlink(BIN, &link).unwrap();
    let mut command = Command::new(&link);
    command
        .env(
            "ANGELIA_FAKE_AGENT_TRANSCRIPT",
            fixture("claude", "todo-write"),
        )
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ]);
    let mut agent = Agent::spawn(command, dir, None);
    agent.prompt("Plan the release.");
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    check_claude(&run, &PLAIN);
}
