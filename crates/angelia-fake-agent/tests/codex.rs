//! Drives every Codex fixture through `angelia-fake-agent` as the daemon
//! would, and checks the output against the App Server specification.

mod support;

use std::process::Command;

use serde_json::{Value, json};
use support::{
    Agent, BIN, Finished, TempDir, check_codex, codex_turn, covers, fixture, test_transcript,
};

/// Answers the next server request with `method` and returns the request.
fn answer(agent: &mut Agent, method: &str, result: Value) -> Value {
    let request = agent.read_until(|line| line["method"] == method && line.get("id").is_some());
    agent.send(json!({"id": request["id"], "result": result}));
    request
}

/// Sends `turn/interrupt` for the running turn.
fn interrupt(agent: &mut Agent, turn: &Value) {
    let thread_id = agent
        .seen
        .iter()
        .find(|line| line["method"] == "thread/started")
        .map(|line| line["params"]["thread"]["id"].clone())
        .unwrap();
    agent.send(json!({"id": 9, "method": "turn/interrupt", "params": {"threadId": thread_id, "turnId": turn["result"]["turn"]["id"]}}));
}

fn finish(mut agent: Agent) -> Finished {
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    run
}

fn status(run: &Finished) -> String {
    let report = check_codex(run);
    report.turns.last().unwrap()["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn item_status(run: &Finished, item: &str) -> Value {
    run.lines
        .iter()
        .rfind(|line| line["method"] == "item/completed" && line["params"]["item"]["id"] == item)
        .map(|line| line["params"]["item"]["status"].clone())
        .unwrap_or_else(|| panic!("{item} never completed"))
}

#[test]
fn agent_message_turn_and_refused_requests() {
    let mut agent = Agent::codex(&fixture("codex", "agent-message"));
    agent.send(json!({"id": "early", "method": "thread/start", "params": {}}));
    let refused = agent.read();
    assert_eq!(
        refused,
        json!({"id": "early", "error": {"code": -32600, "message": "Not initialized"}})
    );
    agent.send_line("this is not JSON");

    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}}}));
    let init = agent.read_until(|line| line["id"] == 1);
    assert!(
        init["result"]["codexHome"]
            .as_str()
            .unwrap()
            .ends_with("codex-home")
    );
    assert!(
        init["result"]["userAgent"]
            .as_str()
            .unwrap()
            .starts_with("angelia-daemon/")
    );
    agent.send(json!({"id": 7, "method": "initialize", "params": {"clientInfo": {"name": "x", "version": "0"}}}));
    let again = agent.read_until(|line| line["id"] == 7);
    assert_eq!(again["error"]["message"], "Already initialized");
    agent.send(json!({"id": 8, "method": "thread/bogus"}));
    let unknown = agent.read_until(|line| line["id"] == 8);
    assert_eq!(unknown["error"]["code"], -32600);
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("thread/start")
    );

    agent.send(json!({"method": "initialized"}));
    agent.send(json!({"id": 2, "method": "thread/start", "params": {"cwd": "/tmp"}}));
    let started = agent.read_until(|line| line["id"] == 2);
    let thread = started["result"]["thread"].clone();
    assert_eq!(thread["status"]["type"], "idle");
    agent.send(json!({"id": 3, "method": "turn/start", "params": {"threadId": thread["id"], "input": [{"type": "text", "text": "What does this repository do?"}]}}));
    let run = finish(agent);
    assert!(
        run.stderr.contains("failed to deserialize"),
        "{}",
        run.stderr
    );

    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "agent-message"));
    assert_eq!(report.turns[0]["status"], "completed");
    let message = run
        .lines
        .iter()
        .find(|line| {
            line["method"] == "item/completed" && line["params"]["item"]["type"] == "agentMessage"
        })
        .unwrap();
    assert_eq!(message["params"]["item"]["text"], "It is a demo service.");
}

#[test]
fn command_accepted_runs_and_a_second_command_fails() {
    let mut agent = Agent::codex(&fixture("codex", "command-approval"));
    codex_turn(&mut agent, "List the files in the workspace.");
    let request = answer(
        &mut agent,
        "item/commandExecution/requestApproval",
        json!({"decision": "accept"}),
    );
    assert_eq!(request["params"]["itemId"], "item-cmd-1");
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "command-approval"));
    assert_eq!(item_status(&run, "item-cmd-1"), "completed");
    assert_eq!(item_status(&run, "item-cmd-2"), "failed");
    assert_eq!(status(&run), "completed");
}

#[test]
fn command_declined_or_cancelled() {
    for (decision, turn) in [("decline", "completed"), ("cancel", "interrupted")] {
        let mut agent = Agent::codex(&fixture("codex", "command-approval"));
        codex_turn(&mut agent, "List the files in the workspace.");
        answer(
            &mut agent,
            "item/commandExecution/requestApproval",
            json!({"decision": decision}),
        );
        let run = finish(agent);
        assert_eq!(item_status(&run, "item-cmd-1"), "declined", "{decision}");
        assert_eq!(status(&run), turn, "{decision}");
    }
}

#[test]
fn command_without_an_answer_ends_on_turn_interrupt() {
    let mut agent = Agent::codex(&fixture("codex", "command-approval"));
    let turn = codex_turn(&mut agent, "List the files in the workspace.");
    agent.read_until(|line| line["method"] == "item/commandExecution/requestApproval");
    interrupt(&mut agent, &turn);
    let run = finish(agent);
    assert!(
        run.lines
            .iter()
            .any(|line| line["id"] == 9 && line["result"] == json!({}))
    );
    assert!(
        run.lines
            .iter()
            .any(|line| line["method"] == "serverRequest/resolved")
    );
    assert_eq!(status(&run), "interrupted");
}

#[test]
fn file_change_accepted_for_the_session() {
    let mut agent = Agent::codex(&fixture("codex", "file-change"));
    codex_turn(&mut agent, "Add notes and retitle the README.");
    answer(
        &mut agent,
        "item/fileChange/requestApproval",
        json!({"decision": "acceptForSession"}),
    );
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "file-change"));
    assert_eq!(item_status(&run, "item-patch-1"), "completed");
    assert!(
        run.lines
            .iter()
            .any(|line| line["method"] == "turn/diff/updated")
    );
}

#[test]
fn model_list_reports_each_model_with_its_reasoning_efforts() {
    let mut agent = Agent::codex(&fixture("codex", "model-list"));
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}}}));
    agent.read_until(|line| line["id"] == 1);
    agent.send(json!({"method": "initialized"}));
    agent.send(json!({"id": 2, "method": "model/list", "params": {"includeHidden": true}}));
    let listed = agent.read_until(|line| line["id"] == 2);
    let run = finish(agent);
    check_codex(&run);
    let models = listed["result"]["data"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert!(listed["result"]["nextCursor"].is_null());
    for model in models {
        let efforts: Vec<&str> = model["supportedReasoningEfforts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| option["reasoningEffort"].as_str().unwrap())
            .collect();
        let default = model["defaultReasoningEffort"].as_str().unwrap();
        assert!(efforts.contains(&default), "{model}");
        assert!(model["displayName"].is_string() && model["hidden"].is_boolean());
    }
    let defaults = models.iter().filter(|model| model["isDefault"] == true);
    assert_eq!(defaults.count(), 1);
}

#[test]
fn plan_only_turn_carries_the_read_only_sandbox_and_is_declined() {
    let mut agent = Agent::codex(&fixture("codex", "plan-only"));
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}}}));
    agent.read_until(|line| line["id"] == 1);
    agent.send(json!({"method": "initialized"}));
    agent.send(json!({"id": 2, "method": "thread/start", "params": {"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write"}}));
    let started = agent.read_until(|line| line["id"] == 2);
    let thread = started["result"]["thread"]["id"].clone();
    agent.send(json!({"id": 3, "method": "turn/start", "params": {"threadId": thread, "model": "gpt-5.5-codex", "effort": "high",
        "sandboxPolicy": {"type": "readOnly"}, "input": [{"type": "text", "text": "Plan how to retitle the README."}]}}));
    agent.read_until(|line| line["id"] == 3);
    answer(
        &mut agent,
        "item/fileChange/requestApproval",
        json!({"decision": "decline"}),
    );
    let run = finish(agent);
    assert_eq!(check_codex(&run).kinds, covers("codex", "plan-only"));
    assert_eq!(item_status(&run, "item-patch-1"), "declined");
    assert_eq!(status(&run), "completed");
}

#[test]
fn a_turn_without_the_read_only_sandbox_does_not_match_plan_only() {
    let mut agent = Agent::codex(&fixture("codex", "plan-only"));
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}}}));
    agent.read_until(|line| line["id"] == 1);
    agent.send(json!({"method": "initialized"}));
    agent.send(json!({"id": 2, "method": "thread/start", "params": {"approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write"}}));
    let started = agent.read_until(|line| line["id"] == 2);
    let thread = started["result"]["thread"]["id"].clone();
    agent.send(json!({"id": 3, "method": "turn/start", "params": {"threadId": thread, "model": "gpt-5.5-codex", "effort": "high",
        "input": [{"type": "text", "text": "Plan how to retitle the README."}]}}));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(3), "{}", run.stderr);
    assert!(run.stderr.contains("sandboxPolicy"), "{}", run.stderr);
}

#[test]
fn file_change_declined() {
    let mut agent = Agent::codex(&fixture("codex", "file-change"));
    codex_turn(&mut agent, "Add notes and retitle the README.");
    answer(
        &mut agent,
        "item/fileChange/requestApproval",
        json!({"decision": "decline"}),
    );
    let run = finish(agent);
    assert_eq!(item_status(&run, "item-patch-1"), "declined");
    assert_eq!(status(&run), "completed");
}

#[test]
fn plan_updates_change_step_statuses() {
    let mut agent = Agent::codex(&fixture("codex", "plan-updates"));
    codex_turn(&mut agent, "Plan the release.");
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "plan-updates"));
    let plans: Vec<&Value> = run
        .lines
        .iter()
        .filter(|line| line["method"] == "turn/plan/updated")
        .collect();
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[1]["params"]["plan"][0]["status"], "completed");
}

#[test]
fn user_input_is_answered() {
    let mut agent = Agent::codex(&fixture("codex", "user-input"));
    codex_turn(&mut agent, "Set up storage for the service.");
    let answers = json!({"answers": {
        "database": {"answers": ["Postgres"]},
        "name": {"answers": ["inventory"]},
    }});
    answer(&mut agent, "item/tool/requestUserInput", answers);
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "user-input"));
    let text = run
        .lines
        .iter()
        .find(|line| {
            line["method"] == "item/completed" && line["params"]["item"]["type"] == "agentMessage"
        })
        .unwrap();
    assert_eq!(
        text["params"]["item"]["text"],
        "The service will use Postgres with a database named inventory."
    );
}

#[test]
fn user_input_without_an_answer_ends_on_turn_interrupt() {
    let mut agent = Agent::codex(&fixture("codex", "user-input"));
    let turn = codex_turn(&mut agent, "Set up storage for the service.");
    agent.read_until(|line| line["method"] == "item/tool/requestUserInput");
    interrupt(&mut agent, &turn);
    let run = finish(agent);
    assert_eq!(status(&run), "interrupted");
}

#[test]
fn failed_turn_reports_the_error() {
    let mut agent = Agent::codex(&fixture("codex", "failed-turn"));
    codex_turn(&mut agent, "Summarize the open issues.");
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "failed-turn"));
    let turn = report.turns.last().unwrap();
    assert_eq!(turn["status"], "failed");
    assert_eq!(turn["error"]["codexErrorInfo"], "usageLimitExceeded");
    let errors: Vec<&Value> = run
        .lines
        .iter()
        .filter(|line| line["method"] == "error")
        .collect();
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[1]["params"]["willRetry"], false);
}

#[test]
fn turn_interrupt_ends_a_streaming_turn() {
    let mut agent = Agent::codex(&fixture("codex", "interrupted-turn"));
    let turn = codex_turn(&mut agent, "Write a long story.");
    agent.read_until(|line| line["method"] == "item/agentMessage/delta");
    interrupt(&mut agent, &turn);
    let run = finish(agent);
    let report = check_codex(&run);
    assert_eq!(report.kinds, covers("codex", "interrupted-turn"));
    assert_eq!(status(&run), "interrupted");
}

#[test]
fn request_without_an_answer_times_out() {
    let mut agent = Agent::codex(&test_transcript("codex-request-timeout"));
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "t", "version": "0"}}}));
    agent.read_until(|line| line["method"] == "item/tool/requestUserInput");
    let warning = agent.read_until(|line| line["method"] == "warning");
    assert_eq!(warning["params"]["message"], "no answer");
    let run = finish(agent);
    assert!(run.stderr.is_empty(), "{}", run.stderr);
}

#[test]
fn unexpected_message_is_a_mismatch() {
    let mut agent = Agent::codex(&fixture("codex", "agent-message"));
    agent.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "t", "version": "0"}}}));
    agent.send(json!({"id": 2, "method": "thread/start", "params": {}}));
    agent.close_stdin();
    let run = agent.finish();
    assert_eq!(run.code, Some(3));
    assert!(run.stderr.contains("step 3"), "{}", run.stderr);
}

#[test]
fn invoked_as_codex_through_a_link() {
    let dir = TempDir::new();
    let link = dir.0.join("codex");
    std::os::unix::fs::symlink(BIN, &link).unwrap();
    let mut command = Command::new(&link);
    command
        .env(
            "ANGELIA_FAKE_AGENT_TRANSCRIPT",
            fixture("codex", "plan-updates"),
        )
        .env("CODEX_HOME", dir.0.join("home"))
        .arg("app-server");
    let mut agent = Agent::spawn(command, dir, None);
    codex_turn(&mut agent, "Plan the release.");
    let run = finish(agent);
    check_codex(&run);
}
