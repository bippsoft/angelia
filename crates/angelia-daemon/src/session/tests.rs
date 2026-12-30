//! The session layer without an agent, through a recorder of its own.

use std::path::PathBuf;

use angelia_protocol::approval::ApprovalParams;
use angelia_protocol::approval::{ApprovalPrompt, ApprovalResponse, ApprovalScope};
use angelia_protocol::method::ApprovalRequest;
use angelia_protocol::session::{ItemStatus, TurnStatus};
use serde_json::{Value, json};

use super::*;

fn sessions() -> (Sessions, broadcast::Receiver<String>) {
    let (notices, receiver) = broadcast::channel(64);
    let supervisor = Supervisor::new(None, &PathBuf::from("/nonexistent"), notices.clone());
    let claude = claude::Options {
        relay: None,
        sockets: PathBuf::from("/nonexistent"),
        prompt_timeout: claude::PROMPT_TIMEOUT,
    };
    (Sessions::new(supervisor, claude, notices), receiver)
}

fn recorder(sessions: &Sessions) -> Recorder {
    sessions.recorder(&"default".into(), &"ta-1".into())
}

fn sent(receiver: &mut broadcast::Receiver<String>) -> Vec<Value> {
    let mut sent = Vec::new();
    while let Ok(text) = receiver.try_recv() {
        sent.push(serde_json::from_str(&text).unwrap());
    }
    sent
}

fn turn(id: &TurnId, status: TurnStatus) -> Turn {
    Turn {
        id: id.clone(),
        status,
        model: Some("claude-opus-5-6".into()),
        thinking: None,
        mode: None,
        usage: None,
        error: None,
        items: Vec::new(),
    }
}

#[test]
fn the_recorder_keeps_the_thread_and_tells_every_client() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let id = recorder.turn_id();
    recorder.turn_started(&turn(&id, TurnStatus::InProgress));
    let item = Item {
        id: recorder.item_id(),
        status: ItemStatus::InProgress,
        content: ItemContent::AgentMessage {
            text: "It is ".into(),
        },
    };
    recorder.item_started(&id, &item);
    recorder.item_delta(&id, &item.id, "a demo.");
    recorder.turn_completed(&turn(&id, TurnStatus::Completed));

    let thread = recorder.thread();
    assert_eq!(thread.model.as_deref(), Some("claude-opus-5-6"));
    assert_eq!(thread.turns.len(), 1);
    assert_eq!(thread.turns[0].status, TurnStatus::Completed);
    assert_eq!(
        thread.turns[0].items[0].content,
        ItemContent::AgentMessage {
            text: "It is a demo.".into()
        },
        "the delta grows the stored item and the end of the turn keeps it"
    );

    let sent = sent(&mut receiver);
    let kinds: Vec<&str> = sent
        .iter()
        .map(|envelope| envelope["routing"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "turn/started",
            "item/started",
            "item/delta",
            "turn/completed"
        ]
    );
    for envelope in &sent {
        assert_eq!(
            envelope["routing"],
            json!({"tenant": "default", "thread": "ta-1", "kind": envelope["routing"]["kind"]}),
            "{envelope}"
        );
    }
    assert_eq!(sent[1]["payload"]["params"]["turn"], id.as_str());
    assert!(
        sent[0]["payload"]["params"]["turn"].get("items").is_none(),
        "{}",
        sent[0]
    );
}

#[test]
fn a_task_without_a_session_reads_an_empty_thread() {
    let (sessions, _receiver) = sessions();
    let thread = sessions.read(&"ta-9".into());
    assert_eq!(thread.id.as_str(), "ta-9");
    assert!(thread.turns.is_empty() && thread.model.is_none());
}

fn approval() -> ApprovalParams {
    ApprovalParams {
        turn: "tu-1".into(),
        item: "it-2".into(),
        prompt: ApprovalPrompt {
            call: "it-1".into(),
            tool: "Bash".into(),
            title: "ls".into(),
            reason: None,
            options: Vec::new(),
            scopes: vec![ApprovalScope::Once],
        },
    }
}

#[tokio::test]
async fn a_request_takes_the_first_answer_and_goes_out_again_on_reconnect() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let params = approval();
    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        async move { recorder.request::<ApprovalRequest>(&params).await }
    });
    tokio::task::yield_now().await;
    let request = loop {
        if let Some(request) = sent(&mut receiver).pop() {
            break request;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(request["routing"]["kind"], "approval/request");
    assert_eq!(request["routing"]["thread"], "ta-1");
    let id = request["payload"]["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("da-"), "{id}");
    assert_eq!(request["routing"]["request"], id.as_str());

    sessions.send_again();
    assert_eq!(sent(&mut receiver), std::slice::from_ref(&request));

    let answer = |option: &str| {
        Response::result(
            Id::from(id.as_str()),
            json!({"option": option, "scope": {"type": "once"}}),
        )
    };
    sessions.respond(answer("allow"));
    sessions.respond(answer("deny"));
    let response = waiting.await.unwrap().unwrap();
    assert_eq!(
        response,
        ApprovalResponse {
            option: "allow".into(),
            scope: ApprovalScope::Once,
        }
    );
    sessions.send_again();
    assert!(
        sent(&mut receiver).is_empty(),
        "an answered request is gone"
    );
}

#[tokio::test]
async fn a_dropped_request_is_withdrawn() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let params = approval();
    let request = recorder.request::<ApprovalRequest>(&params);
    // Polling once sends the request, and dropping it withdraws it.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(10), request).await;
    assert_eq!(sent(&mut receiver).len(), 1);
    assert!(sessions.link.pending().is_empty());
}

/// The next request the recorder sent, once it has.
async fn next_request(receiver: &mut broadcast::Receiver<String>) -> Value {
    loop {
        if let Some(request) = sent(receiver).pop() {
            return request;
        }
        tokio::task::yield_now().await;
    }
}

/// The routing of `request` as the coordinator writes it on the answer of
/// the client connection `client`.
fn from_client(request: &Value, client: &str) -> Routing {
    let mut routing: Routing = serde_json::from_value(request["routing"].clone()).unwrap();
    routing.client = Some(client.into());
    routing
}

#[tokio::test]
async fn only_a_result_answers_and_an_error_leaves_the_request_waiting() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let params = approval();
    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        async move { recorder.answered::<ApprovalRequest>(&params).await }
    });
    let request = next_request(&mut receiver).await;
    let id = Id::from(request["payload"]["id"].as_str().unwrap());

    // A client without a handler answers method not found.
    sessions.respond_from(
        &from_client(&request, "cl-cli"),
        Response::error(
            Some(id.clone()),
            ErrorObject::new(error_code::METHOD_NOT_FOUND, "method not found"),
        ),
    );
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished(), "an error is no answer");
    sessions.send_again();
    assert_eq!(
        sent(&mut receiver),
        std::slice::from_ref(&request),
        "the request still waits"
    );

    sessions.respond_from(
        &from_client(&request, "cl-web"),
        Response::result(id, json!({"option": "allow", "scope": {"type": "once"}})),
    );
    let answered = waiting.await.unwrap().unwrap();
    assert_eq!(answered.result.option, "allow");
    assert_eq!(
        answered.client.as_ref().map(ClientId::as_str),
        Some("cl-web"),
        "the answer comes from the client that answered with a result"
    );
}

#[tokio::test]
async fn a_client_that_reads_the_thread_receives_its_waiting_requests() {
    let (sessions, mut receiver) = sessions();
    let first = recorder(&sessions);
    let other = sessions.recorder(&"default".into(), &"ta-2".into());
    let ask = |recorder: &Recorder| {
        let recorder = recorder.clone();
        tokio::spawn(async move { recorder.answered::<ApprovalRequest>(&approval()).await })
    };
    let waiting = ask(&first);
    let request = next_request(&mut receiver).await;
    let _other = ask(&other);
    next_request(&mut receiver).await;
    let second = ask(&first);
    let later = next_request(&mut receiver).await;

    sessions.send_waiting_to(&"ta-1".into(), &"cl-late".into());
    let delivered = sent(&mut receiver);
    let mut expected = [request.clone(), later.clone()];
    for envelope in &mut expected {
        envelope["routing"]["client"] = json!("cl-late");
    }
    assert_eq!(
        delivered, expected,
        "the requests of the thread go to the reading client alone, oldest first"
    );
    sessions.send_waiting_to(&"ta-9".into(), &"cl-late".into());
    assert!(
        sent(&mut receiver).is_empty(),
        "a thread without requests sends none"
    );

    // The answer of the late client counts as for the request sent at once.
    sessions.respond_from(
        &from_client(&request, "cl-late"),
        Response::result(
            Id::from(request["payload"]["id"].as_str().unwrap()),
            json!({"option": "allow", "scope": {"type": "once"}}),
        ),
    );
    let answered = waiting.await.unwrap().unwrap();
    assert_eq!(answered.result.option, "allow");
    assert_eq!(
        answered.client.as_ref().map(ClientId::as_str),
        Some("cl-late")
    );
    assert_eq!(
        answered.request,
        Id::from(request["payload"]["id"].as_str().unwrap())
    );

    sessions.send_waiting_to(&"ta-1".into(), &"cl-late".into());
    let again = sent(&mut receiver);
    assert_eq!(again.len(), 1, "an answered request is gone: {again:?}");
    assert_eq!(again[0]["payload"]["id"], later["payload"]["id"]);
    second.abort();
}

#[tokio::test]
async fn an_error_from_the_coordinator_answers_its_request() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let params = angelia_protocol::approval::RuleMatchParams {
        task: "ta-1".into(),
        item: "it-2".into(),
        call: angelia_protocol::approval::RuleCall {
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
            paths: Vec::new(),
        },
    };
    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        async move {
            recorder
                .coordinator::<angelia_protocol::method::RuleMatch>(&params)
                .await
        }
    });
    let request = next_request(&mut receiver).await;
    let routing: Routing = serde_json::from_value(request["routing"].clone()).unwrap();
    sessions.respond_from(
        &routing,
        Response::error(
            Some(Id::from(request["payload"]["id"].as_str().unwrap())),
            ErrorObject::new(error_code::INTERNAL_ERROR, "storage is down"),
        ),
    );
    let error = waiting.await.unwrap().unwrap_err();
    assert_eq!(error.message, "storage is down");
}

#[tokio::test]
async fn the_first_turn_names_a_known_agent() {
    let (sessions, _receiver) = sessions();
    let context = TurnContext {
        workspace: Workspace {
            task: "ta-1".into(),
            repository: "re-1".into(),
            vcs: angelia_protocol::repository::Vcs::Git,
            path: "/nonexistent".into(),
            base: "0".repeat(40),
        },
        environment: ResolvedEnvironment {
            source: angelia_protocol::environment::EnvironmentSource::Flake,
            set: Default::default(),
            unset: Default::default(),
        },
    };
    let start = |agent: Option<&str>| TurnStartParams {
        text: "hello".into(),
        agent: agent.map(str::to_owned),
        ..TurnStartParams::default()
    };
    let tenant = TenantId::from("default");
    let task = TaskId::from("ta-1");
    let error = sessions
        .turn(&tenant, &task, start(None), context.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, error_code::INVALID_PARAMS);
    let error = sessions
        .turn(&tenant, &task, start(Some("gemini")), context.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, error_code::AGENT_REFUSED);
    assert_eq!(error.message, "this daemon runs no agent named `gemini`");
    // A daemon that cannot name its own binary starts no session.
    let error = sessions
        .turn(&tenant, &task, start(Some("claude")), context)
        .await
        .unwrap_err();
    assert_eq!(error.code, error_code::AGENT_REFUSED, "{}", error.message);
    let error = sessions
        .interrupt(&"ta-2".into(), &"tu-1".into())
        .await
        .unwrap_err();
    assert_eq!(error.code, error_code::AGENT_REFUSED);
}
