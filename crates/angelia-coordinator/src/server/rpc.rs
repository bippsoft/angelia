//! JSON-RPC over the v1 envelope of ADR 0008, for one authenticated client.
//!
//! Each WebSocket text message is one envelope. [`handle_text`] decodes it,
//! hands a message for a daemon to the router of ADR 0051 without reading
//! its payload, continues the sender's trace from `traceparent`, answers the
//! request when the coordinator handles its method, and returns the envelope
//! to send back.
//!
//! - **Version mismatch.** An envelope from another protocol version is
//!   answered with [`error_code::UNSUPPORTED_VERSION`] and an
//!   [`UnsupportedVersionData`], in a current-version envelope.
//! - **Broken rules.** A message that is not JSON is a parse error. An
//!   envelope of the wrong shape, a malformed frame, a kind that differs
//!   from the payload method, a binary message and a request for another
//!   tenant are invalid requests. Each answer echoes the request id and the
//!   kind when the text still names them, and `null` and an empty kind when
//!   it does not.
//! - **Methods.** The coordinator answers `account/session`. The task and
//!   rule methods need storage, so they come back as a [`Call`] that the
//!   connection runs with [`super::tasks`] or [`super::rules`]. A method
//!   whose direction is `client_to_daemon` or `daemon_to_client` is
//!   routed. Every other request
//!   is answered with method not found, and other notifications and
//!   responses from a client are ignored, `task/changed` among them.

use angelia_protocol::method::{
    AccountSession, AccountSessionParams, AccountSessionRead, RequestMethod as _,
};
use angelia_protocol::{
    DaemonId, DecodeError, Envelope, ErrorObject, Id, Message, Outcome, Params, Request, Response,
    Routing, ThreadId, UnsupportedVersionData, error_code,
};
use serde_json::Value;
use tracing::Span;

use crate::tenant;
use crate::trace_context;

/// What to do with one message from a client.
#[derive(Debug)]
pub enum Handled {
    /// Send this envelope back.
    Answer(Envelope),
    /// Hand this envelope to the router, which has not looked at its payload.
    Route(Envelope),
    /// Run this request, which the tenant check let through, and answer it.
    Call(Call),
    /// Nothing.
    Nothing,
}

/// A request for the coordinator that needs more than the session to answer.
#[derive(Debug)]
pub struct Call {
    /// The routing of the answer, with the session's tenant.
    pub routing: Routing,
    pub request: Request,
    /// The span of the request, which continues the sender's trace.
    pub span: Span,
}

impl From<Option<Envelope>> for Handled {
    fn from(answer: Option<Envelope>) -> Self {
        answer.map_or(Self::Nothing, Self::Answer)
    }
}

/// Handles one text message from a client.
pub fn handle_text(text: &str, session: &AccountSession) -> Handled {
    let envelope = match decode(text) {
        Ok(envelope) => envelope,
        Err(answer) => return answer.map(|answer| *answer).into(),
    };
    if super::router::routes(&envelope.routing.kind) {
        return Handled::Route(envelope);
    }
    answer(text, envelope, session)
}

/// Decodes an envelope without reading its payload, or returns the error
/// answer for text that is not one.
pub fn decode(text: &str) -> Result<Envelope, Option<Box<Envelope>>> {
    match Envelope::from_json(text) {
        Ok(envelope) => Ok(envelope),
        Err(error) => {
            let echo = Echo::from_text(text);
            let reply = match error {
                DecodeError::UnsupportedVersion { found } => {
                    tracing::info!(
                        found,
                        "refused an envelope from an unsupported protocol version"
                    );
                    let mut object =
                        ErrorObject::new(error_code::UNSUPPORTED_VERSION, error.to_string());
                    object.data = serde_json::to_value(UnsupportedVersionData::new(found)).ok();
                    object
                }
                DecodeError::Json(_) if echo.not_json => {
                    ErrorObject::new(error_code::PARSE_ERROR, error.to_string())
                }
                _ => ErrorObject::new(error_code::INVALID_REQUEST, error.to_string()),
            };
            let id = echo.id.clone();
            Err(reply_envelope(echo.routing(), Response::error(id, reply), None).map(Box::new))
        }
    }
}

/// Answers a message for the coordinator itself.
fn answer(text: &str, envelope: Envelope, session: &AccountSession) -> Handled {
    let span = tracing::info_span!("rpc", kind = %envelope.routing.kind);
    if let Some(traceparent) = &envelope.traceparent
        && let Err(error) = trace_context::extract(&span, traceparent)
    {
        tracing::debug!(%error, "starting a new trace");
    }
    let entered = span.enter();

    let routing = Routing {
        tenant: tenant::single_tenant(),
        ..envelope.routing.clone()
    };
    let frame = match envelope.frame() {
        Ok(frame) => frame,
        Err(error) => {
            let id = Echo::from_text(text).id;
            let code = match error {
                DecodeError::Json(_) => error_code::PARSE_ERROR,
                _ => error_code::INVALID_REQUEST,
            };
            let reply = Response::error(id, ErrorObject::new(code, error.to_string()));
            return reply_envelope(routing, reply, Some(&span)).into();
        }
    };

    let request = match frame {
        Message::Request(request) => request,
        Message::Notification(notification) => {
            tracing::debug!(method = %notification.method, "ignored a notification from a client");
            return Handled::Nothing;
        }
        Message::Response(response) => {
            tracing::debug!(id = ?response.id, "ignored a response from a client");
            return Handled::Nothing;
        }
    };

    let reply = if envelope.routing.tenant.as_str() != tenant::SINGLE_TENANT {
        Response::error(
            Some(request.id),
            ErrorObject::new(
                error_code::INVALID_REQUEST,
                format!(
                    "unknown tenant `{}`. This coordinator serves the tenant `{}`",
                    envelope.routing.tenant,
                    tenant::SINGLE_TENANT
                ),
            ),
        )
    } else if super::tasks::handles(&request.method) || super::rules::handles(&request.method) {
        drop(entered);
        return Handled::Call(Call {
            routing,
            request,
            span,
        });
    } else {
        call(request, session)
    };
    reply_envelope(routing, reply, Some(&span)).into()
}

/// Answers a binary message, which ADR 0008 does not allow.
pub fn handle_binary() -> Option<Envelope> {
    let routing = Echo::default().routing();
    let error = ErrorObject::new(
        error_code::INVALID_REQUEST,
        "envelopes travel in WebSocket text messages, not binary ones",
    );
    reply_envelope(routing, Response::error(None, error), None)
}

/// Runs a request the tenant check let through.
fn call(request: Request, session: &AccountSession) -> Response {
    match request.method.as_str() {
        AccountSessionRead::NAME => match params::<AccountSessionParams>(request.params) {
            Ok(_) => match serde_json::to_value(session) {
                Ok(result) => Response::result(request.id, result),
                Err(error) => Response::error(
                    Some(request.id),
                    ErrorObject::new(error_code::INTERNAL_ERROR, error.to_string()),
                ),
            },
            Err(error) => Response::error(Some(request.id), error),
        },
        method => Response::error(
            Some(request.id),
            ErrorObject::new(
                error_code::METHOD_NOT_FOUND,
                format!("the method `{method}` is not available on this coordinator"),
            ),
        ),
    }
}

/// Decodes named params, treating absent params as an empty object.
pub(super) fn params<P: serde::de::DeserializeOwned>(
    params: Option<Params>,
) -> Result<P, ErrorObject> {
    let object = match params {
        None => serde_json::Map::new(),
        Some(Params::Object(object)) => object,
        Some(Params::Array(_)) => {
            return Err(ErrorObject::new(
                error_code::INVALID_PARAMS,
                "this method takes named params",
            ));
        }
    };
    serde_json::from_value(Value::Object(object))
        .map_err(|error| ErrorObject::new(error_code::INVALID_PARAMS, error.to_string()))
}

pub(super) fn reply_envelope(
    routing: Routing,
    response: Response,
    span: Option<&Span>,
) -> Option<Envelope> {
    if let Outcome::Error(error) = &response.outcome {
        tracing::debug!(code = error.code, message = %error.message, "answered with an error");
    }
    let envelope = envelope(routing, &Message::Response(response))?;
    Some(match span.and_then(trace_context::inject) {
        Some(traceparent) => envelope.with_traceparent(traceparent),
        None => envelope,
    })
}

/// Wraps `frame` in a current-version envelope.
pub(super) fn envelope(routing: Routing, frame: &Message) -> Option<Envelope> {
    Envelope::new(routing, frame)
        .inspect_err(|error| tracing::error!(%error, "cannot encode a frame"))
        .ok()
}

/// What an answer can echo from text that did not decode as an envelope.
#[derive(Debug, Default)]
struct Echo {
    not_json: bool,
    id: Option<Id>,
    kind: String,
    daemon: Option<DaemonId>,
    thread: Option<ThreadId>,
}

impl Echo {
    fn from_text(text: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Self {
                not_json: true,
                ..Self::default()
            };
        };
        let string = |value: &Value| value.as_str().map(str::to_owned);
        let routing = &value["routing"];
        let payload = &value["payload"];
        Self {
            not_json: false,
            id: match &payload["id"] {
                Value::String(id) => Some(Id::String(id.clone())),
                Value::Number(id) => id.as_i64().map(Id::Number),
                _ => None,
            },
            kind: string(&routing["kind"])
                .or_else(|| string(&payload["method"]))
                .unwrap_or_default(),
            daemon: string(&routing["daemon"]).map(DaemonId::from),
            thread: string(&routing["thread"]).map(ThreadId::from),
        }
    }

    fn routing(self) -> Routing {
        Routing {
            daemon: self.daemon,
            thread: self.thread,
            ..Routing::new(tenant::single_tenant(), self.kind)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn session() -> AccountSession {
        AccountSession {
            tenant: tenant::single_tenant(),
            user_id: "0190a8b4-0000-7000-8000-000000000000".into(),
            username: "owner".into(),
            display_name: None,
            expires_at: 1_800_000_000,
        }
    }

    fn answer_to(text: &str) -> Envelope {
        match handle_text(text, &session()) {
            Handled::Answer(reply) => reply,
            other => panic!("expected an answer, got {other:?}"),
        }
    }

    /// Sends `message` and returns the answer as JSON.
    fn answer(message: Value) -> Value {
        serde_json::to_value(answer_to(&message.to_string())).unwrap()
    }

    fn envelope(kind: &str, payload: Value) -> Value {
        json!({"version": 1, "routing": {"tenant": "default", "kind": kind}, "payload": payload})
    }

    #[test]
    fn account_session_returns_the_session() {
        let reply = answer(envelope(
            "account/session",
            json!({"jsonrpc": "2.0", "id": 1, "method": "account/session"}),
        ));
        assert_eq!(reply["version"], 1);
        assert_eq!(
            reply["routing"],
            json!({"tenant": "default", "kind": "account/session"})
        );
        assert_eq!(
            reply["payload"],
            json!({"jsonrpc": "2.0", "id": 1, "result": serde_json::to_value(session()).unwrap()})
        );
    }

    #[test]
    fn other_methods_are_not_found() {
        let reply = answer(json!({
            "version": 1,
            "routing": {"tenant": "default", "daemon": "devbox-1", "thread": "th-1", "kind": "landing/sign"},
            "payload": {"jsonrpc": "2.0", "id": "r1", "method": "landing/sign", "params": {"text": "hi"}},
        }));
        assert_eq!(
            reply["routing"],
            json!({"tenant": "default", "daemon": "devbox-1", "thread": "th-1", "kind": "landing/sign"})
        );
        assert_eq!(reply["payload"]["id"], "r1");
        assert_eq!(
            reply["payload"]["error"]["code"],
            error_code::METHOD_NOT_FOUND
        );
    }

    #[test]
    fn daemon_methods_are_routed_without_reading_the_payload() {
        for kind in ["turn/start", "approval/request"] {
            // A payload that is no frame, as ciphertext would be.
            let text = json!({
                "version": 1,
                "routing": {"tenant": "acme", "daemon": "devbox-1", "kind": kind},
                "payload": "c2VhbGVk",
            })
            .to_string();
            let Handled::Route(envelope) = handle_text(&text, &session()) else {
                panic!("{kind} was not routed");
            };
            assert_eq!(envelope.payload.as_str(), r#""c2VhbGVk""#);
        }
    }

    #[test]
    fn task_methods_are_calls_and_task_changes_from_a_client_are_ignored() {
        for method in ["task/create", "task/list", "task/update"] {
            let text = envelope(method, json!({"jsonrpc": "2.0", "id": 3, "method": method}));
            let Handled::Call(call) = handle_text(&text.to_string(), &session()) else {
                panic!("{method} is not a call");
            };
            assert_eq!(call.request.method, method);
            assert_eq!(call.routing.kind, method);
        }
        let forged = envelope(
            "task/changed",
            json!({"jsonrpc": "2.0", "method": "task/changed", "params": {}}),
        );
        let handled = handle_text(&forged.to_string(), &session());
        assert!(matches!(handled, Handled::Nothing), "{handled:?}");
    }

    #[test]
    fn a_version_mismatch_is_answered_with_a_typed_error() {
        let reply = answer(json!({
            "version": 2,
            "routing": {"tenant": "default", "kind": "account/session"},
            "payload": {"jsonrpc": "2.0", "id": 9, "method": "account/session"},
            "encrypted": true,
        }));
        assert_eq!(reply["version"], 1);
        assert_eq!(reply["routing"]["kind"], "account/session");
        let payload = &reply["payload"];
        assert_eq!(payload["id"], 9);
        assert_eq!(payload["error"]["code"], error_code::UNSUPPORTED_VERSION);
        assert_eq!(
            payload["error"]["data"],
            json!({"found": 2, "supported": [1]})
        );
    }

    #[test]
    fn a_version_mismatch_of_any_shape_is_answered() {
        let reply = answer(json!({"version": 7, "something": "else"}));
        assert_eq!(reply["routing"]["kind"], "");
        assert_eq!(reply["payload"]["id"], Value::Null);
        assert_eq!(reply["payload"]["error"]["data"]["found"], 7);
    }

    #[test]
    fn text_that_is_not_json_is_a_parse_error() {
        let reply = serde_json::to_value(answer_to("{not json")).unwrap();
        assert_eq!(reply["payload"]["error"]["code"], error_code::PARSE_ERROR);
        assert_eq!(reply["payload"]["id"], Value::Null);
    }

    #[test]
    fn rule_breaking_frames_are_invalid_requests() {
        let cases = [
            // No routing.
            json!({"version": 1, "payload": {"jsonrpc": "2.0", "id": 1, "method": "m"}}),
            // A batch.
            envelope("m", json!([{"jsonrpc": "2.0", "id": 1, "method": "m"}])),
            // A null request id.
            envelope("m", json!({"jsonrpc": "2.0", "id": null, "method": "m"})),
            // A member JSON-RPC does not define.
            envelope(
                "m",
                json!({"jsonrpc": "2.0", "id": 1, "method": "m", "extra": 1}),
            ),
            // A kind that differs from the method. The daemon checks the
            // kinds the coordinator routes.
            envelope(
                "account/session",
                json!({"jsonrpc": "2.0", "id": 1, "method": "landing/sign"}),
            ),
            // Another tenant.
            json!({
                "version": 1,
                "routing": {"tenant": "acme", "kind": "account/session"},
                "payload": {"jsonrpc": "2.0", "id": 1, "method": "account/session"},
            }),
        ];
        for case in cases {
            let reply = answer(case.clone());
            assert_eq!(reply["version"], 1, "{case}");
            assert_eq!(
                reply["payload"]["error"]["code"],
                error_code::INVALID_REQUEST,
                "{case}"
            );
        }
        let reply = answer(envelope(
            "account/session",
            json!({"jsonrpc": "2.0", "id": 4, "method": "landing/sign"}),
        ));
        assert_eq!(reply["payload"]["id"], 4);
        assert_eq!(reply["routing"]["kind"], "account/session");
    }

    #[test]
    fn positional_params_are_invalid_params() {
        let reply = answer(envelope(
            "account/session",
            json!({"jsonrpc": "2.0", "id": 1, "method": "account/session", "params": []}),
        ));
        assert_eq!(
            reply["payload"]["error"]["code"],
            error_code::INVALID_PARAMS
        );
    }

    #[test]
    fn notifications_and_responses_get_no_answer() {
        for payload in [
            json!({"jsonrpc": "2.0", "method": "m"}),
            json!({"jsonrpc": "2.0", "id": 1, "result": null}),
        ] {
            let handled = handle_text(&envelope("m", payload).to_string(), &session());
            assert!(matches!(handled, Handled::Nothing), "{handled:?}");
        }
    }

    #[test]
    fn binary_messages_are_invalid_requests() {
        let reply = serde_json::to_value(handle_binary().unwrap()).unwrap();
        assert_eq!(
            reply["payload"]["error"]["code"],
            error_code::INVALID_REQUEST
        );
    }

    #[test]
    fn the_answer_continues_the_senders_trace() {
        use opentelemetry::trace::TracerProvider as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        let sent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let mut message = envelope(
            "account/session",
            json!({"jsonrpc": "2.0", "id": 1, "method": "account/session"}),
        );
        message["traceparent"] = json!(sent);
        let reply =
            tracing::subscriber::with_default(subscriber, || answer_to(&message.to_string()));
        let received = reply.traceparent.expect("the answer carries a traceparent");
        assert_eq!(received.split('-').nth(1), sent.split('-').nth(1));
        assert_ne!(received.split('-').nth(2), sent.split('-').nth(2));
    }
}
