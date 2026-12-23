//! Messages in the shapes the App Server specification describes, decoded
//! and encoded through the generated types.

use angelia_codex_protocol::{
    ApprovalsReviewer, ClientInfo, ClientNotification, ClientRequest, CodexErrorInfo,
    CommandExecutionApprovalDecision, CommandExecutionRequestApprovalResponse,
    CommandExecutionStatus, InitializeParams, InitializeResponse, JSONRPCMessage, RequestId,
    ServerNotification, ServerNotificationVariant, ServerRequest, ThreadActiveFlag,
    ThreadItemVariant, ThreadStartParams, ThreadStatus, TurnStatus,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{value}: {e}"))
}

fn encode(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn version_is_the_pinned_one() {
    assert_eq!(angelia_codex_protocol::CODEX_VERSION, "0.179.0");
}

#[test]
fn initialize_handshake() {
    let request = ClientRequest::Initialize {
        id: RequestId::Integer(1),
        params: InitializeParams {
            client_info: ClientInfo {
                name: "angelia-daemon".to_owned(),
                title: None,
                version: "0.0.0".to_owned(),
            },
            capabilities: None,
        },
    };
    assert_eq!(
        encode(&request),
        json!({
            "method": "initialize",
            "id": 1,
            "params": {"clientInfo": {"name": "angelia-daemon", "version": "0.0.0"}},
        })
    );

    let response: InitializeResponse = decode(json!({
        "codexHome": "/var/lib/angelia/codex",
        "platformFamily": "unix",
        "platformOs": "linux",
        "userAgent": "angelia-daemon/0.179.0",
    }));
    assert_eq!(response.platform_family, "unix");

    assert_eq!(
        encode(&ClientNotification::Initialized),
        json!({"method": "initialized"})
    );
}

#[test]
fn absent_options_are_left_out() {
    let request = ClientRequest::ThreadStart {
        id: RequestId::String("t-1".to_owned()),
        params: ThreadStartParams {
            cwd: Some("/work/repo".to_owned()),
            approvals_reviewer: Some(ApprovalsReviewer::User),
            ..ThreadStartParams::default()
        },
    };
    assert_eq!(
        encode(&request),
        json!({
            "method": "thread/start",
            "id": "t-1",
            "params": {"cwd": "/work/repo", "approvalsReviewer": "user"},
        })
    );
}

#[test]
fn request_ids_keep_their_type() {
    for id in [json!(7), json!("seven")] {
        let decoded: RequestId = decode(id.clone());
        assert_eq!(encode(&decoded), id);
    }
}

#[test]
fn frames_are_told_apart() {
    let request: JSONRPCMessage = decode(json!({"id": 3, "method": "thread/read", "params": {}}));
    assert!(matches!(request, JSONRPCMessage::JSONRPCRequest(_)));
    let notification: JSONRPCMessage = decode(json!({"method": "turn/started", "params": {}}));
    assert!(matches!(
        notification,
        JSONRPCMessage::JSONRPCNotification(_)
    ));
    let response: JSONRPCMessage = decode(json!({"id": 3, "result": {}}));
    assert!(matches!(response, JSONRPCMessage::JSONRPCResponse(_)));
    let error: JSONRPCMessage = decode(json!({
        "id": 3,
        "error": {"code": -32600, "message": "Not initialized"},
    }));
    let JSONRPCMessage::JSONRPCError(error) = error else {
        panic!("an error frame decoded as {error:?}");
    };
    assert_eq!(error.error.code, -32600);
}

#[test]
fn notifications_keep_their_emission_time() {
    let notification: ServerNotification = decode(json!({
        "method": "turn/started",
        "emittedAtMs": 1_766_000_000_000_i64,
        "params": {
            "threadId": "th-1",
            "turn": {"id": "tu-1", "status": "inProgress", "items": []},
        },
    }));
    assert_eq!(notification.emitted_at_ms, Some(1_766_000_000_000));
    let ServerNotificationVariant::TurnStarted { params } = notification.variant else {
        panic!("decoded as {:?}", notification.variant);
    };
    assert_eq!(params.turn.status, TurnStatus::InProgress);
}

#[test]
fn items_carry_their_kind_and_times() {
    let notification: ServerNotification = decode(json!({
        "method": "item/started",
        "params": {
            "threadId": "th-1",
            "turnId": "tu-1",
            "startedAtMs": 1_766_000_000_100_i64,
            "item": {
                "type": "commandExecution",
                "id": "it-1",
                "command": "cargo test",
                "cwd": "/work/repo",
                "commandActions": [{"type": "unknown", "command": "cargo test"}],
                "status": "inProgress",
                "startedAtMs": 1_766_000_000_100_i64,
            },
        },
    }));
    let ServerNotificationVariant::ItemStarted { params } = notification.variant else {
        panic!("decoded as {:?}", notification.variant);
    };
    assert_eq!(params.item.started_at_ms, Some(1_766_000_000_100));
    let ThreadItemVariant::CommandExecution {
        command, status, ..
    } = &params.item.variant
    else {
        panic!("decoded as {:?}", params.item.variant);
    };
    assert_eq!(command, "cargo test");
    assert_eq!(*status, CommandExecutionStatus::InProgress);

    // The item stays flat on the wire when it is written again.
    let item = encode(&params.item);
    assert_eq!(item["type"], "commandExecution");
    assert_eq!(item["startedAtMs"], 1_766_000_000_100_i64);
}

#[test]
fn approvals_decode_and_their_answers_encode() {
    let request: ServerRequest = decode(json!({
        "method": "item/commandExecution/requestApproval",
        "id": 12,
        "params": {
            "threadId": "th-1",
            "turnId": "tu-1",
            "itemId": "it-1",
            "startedAtMs": 1_766_000_000_200_i64,
            "command": "rm build.log",
            "proposedExecpolicyAmendment": ["rm"],
        },
    }));
    let ServerRequest::ItemCommandExecutionRequestApproval { id, params } = request else {
        panic!("decoded as {request:?}");
    };
    assert_eq!(id, RequestId::Integer(12));
    assert_eq!(
        params.proposed_execpolicy_amendment,
        Some(vec!["rm".to_owned()])
    );

    let answers = [
        (CommandExecutionApprovalDecision::Accept, json!("accept")),
        (
            CommandExecutionApprovalDecision::AcceptForSession,
            json!("acceptForSession"),
        ),
        (
            CommandExecutionApprovalDecision::AcceptWithExecpolicyAmendment {
                execpolicy_amendment: vec!["rm".to_owned()],
            },
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["rm"]}}),
        ),
        (CommandExecutionApprovalDecision::Decline, json!("decline")),
        (CommandExecutionApprovalDecision::Cancel, json!("cancel")),
    ];
    for (decision, wire) in answers {
        let response = CommandExecutionRequestApprovalResponse { decision };
        assert_eq!(encode(&response), json!({"decision": wire}));
        assert_eq!(
            decode::<CommandExecutionRequestApprovalResponse>(json!({"decision": wire})),
            response
        );
    }
}

#[test]
fn error_categories_cover_strings_objects_and_others() {
    let cases = [
        (
            json!("usageLimitExceeded"),
            CodexErrorInfo::UsageLimitExceeded,
        ),
        (
            json!({"httpConnectionFailed": {"httpStatusCode": 502}}),
            CodexErrorInfo::HttpConnectionFailed {
                http_status_code: Some(502),
            },
        ),
        (
            json!("aCategoryAddedLater"),
            CodexErrorInfo::Unknown(json!("aCategoryAddedLater")),
        ),
    ];
    for (wire, expected) in cases {
        let decoded: CodexErrorInfo = decode(wire.clone());
        assert_eq!(decoded, expected);
        assert_eq!(encode(&decoded), wire);
    }
}

#[test]
fn thread_status_is_tagged_by_type() {
    let status: ThreadStatus =
        decode(json!({"type": "active", "activeFlags": ["waitingOnApproval"]}));
    assert_eq!(
        status,
        ThreadStatus::Active {
            active_flags: vec![ThreadActiveFlag::WaitingOnApproval],
        }
    );
    assert_eq!(encode(&ThreadStatus::Idle), json!({"type": "idle"}));
}

#[test]
fn requests_without_params_leave_them_out() {
    let request: ClientRequest = decode(json!({"method": "config/mcpServer/reload", "id": 4}));
    assert_eq!(
        encode(&request),
        json!({"method": "config/mcpServer/reload", "id": 4})
    );
}
