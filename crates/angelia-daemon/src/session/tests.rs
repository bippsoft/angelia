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
    Recorder {
        task: "ta-1".into(),
        tenant: "default".into(),
        link: Arc::clone(&sessions.link),
        thread: Arc::new(Mutex::new(Thread {
            id: "ta-1".into(),
            model: None,
            thinking: None,
            mode: None,
            turns: Vec::new(),
        })),
        ids: Arc::new(AtomicU64::new(1)),
    }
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
async fn a_dropped_request_is_withdrawn_and_an_error_answer_is_returned() {
    let (sessions, mut receiver) = sessions();
    let recorder = recorder(&sessions);
    let params = approval();
    let request = recorder.request::<ApprovalRequest>(&params);
    // Polling once sends the request, and dropping it withdraws it.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(10), request).await;
    assert_eq!(sent(&mut receiver).len(), 1);
    assert!(sessions.link.pending().is_empty());

    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        let params = approval();
        async move { recorder.request::<ApprovalRequest>(&params).await }
    });
    let id = loop {
        if let Some(request) = sent(&mut receiver).pop() {
            break request["payload"]["id"].as_str().unwrap().to_owned();
        }
        tokio::task::yield_now().await;
    };
    sessions.respond(Response::error(
        Some(Id::from(id)),
        ErrorObject::new(error_code::INTERNAL_ERROR, "the dock closed"),
    ));
    let error = waiting.await.unwrap().unwrap_err();
    assert_eq!(error.message, "the dock closed");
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
