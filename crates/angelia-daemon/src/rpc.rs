//! The envelopes the coordinator routes to the daemon under ADR 0051.
//!
//! The daemon hosts no sessions yet, so it answers each request with method
//! not found. The answer keeps the routing of the request, which names the
//! client in `routing.client` and the id in `routing.request`, so the
//! coordinator returns it to the client that asked. A request whose payload
//! method differs from its kind is an invalid request, as ADR 0008 requires
//! of a receiver. Notifications and responses get no answer.

use angelia_protocol::{Envelope, ErrorObject, Id, Message, Response, Routing, error_code};

/// The text to send back for the text message `text`, if any.
pub fn answer(text: &str) -> Option<String> {
    let envelope = match Envelope::from_json(text) {
        Ok(envelope) => envelope,
        Err(error) => {
            eprintln!("Ignored a message from the coordinator: {error}.");
            return None;
        }
    };
    let (id, error) = match envelope.frame() {
        Ok(Message::Request(request)) => (
            Some(request.id),
            ErrorObject::new(
                error_code::METHOD_NOT_FOUND,
                format!(
                    "the method `{}` is not available on this daemon",
                    request.method
                ),
            ),
        ),
        Ok(Message::Notification(_) | Message::Response(_)) => return None,
        // A frame that did not decode has no id to read.
        Err(error) => (
            envelope.routing.request.clone(),
            ErrorObject::new(error_code::INVALID_REQUEST, error.to_string()),
        ),
    };
    reply(envelope.routing, id, error)
}

fn reply(routing: Routing, id: Option<Id>, error: ErrorObject) -> Option<String> {
    let envelope = Envelope::new(routing, &Message::Response(Response::error(id, error))).ok()?;
    serde_json::to_string(&envelope).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn routed(kind: &str, payload: Value) -> String {
        json!({
            "version": 1,
            "routing": {"tenant": "default", "daemon": "d-1", "kind": kind, "client": "cl-1", "request": 7},
            "payload": payload,
        })
        .to_string()
    }

    fn parse(text: Option<String>) -> Value {
        serde_json::from_str(&text.expect("an answer")).unwrap()
    }

    #[test]
    fn a_request_is_answered_under_its_own_routing() {
        let answer = parse(answer(&routed(
            "thread/read",
            json!({"jsonrpc": "2.0", "id": 7, "method": "thread/read"}),
        )));
        assert_eq!(
            answer["routing"],
            json!({"tenant": "default", "daemon": "d-1", "kind": "thread/read", "client": "cl-1", "request": 7})
        );
        assert_eq!(answer["payload"]["id"], 7);
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::METHOD_NOT_FOUND
        );
    }

    #[test]
    fn a_kind_that_differs_from_the_method_is_an_invalid_request() {
        let answer = parse(answer(&routed(
            "thread/read",
            json!({"jsonrpc": "2.0", "id": 7, "method": "landing/sign"}),
        )));
        assert_eq!(answer["payload"]["id"], 7);
        assert_eq!(
            answer["payload"]["error"]["code"],
            error_code::INVALID_REQUEST
        );
    }

    #[test]
    fn notifications_responses_and_other_text_get_no_answer() {
        for text in [
            routed(
                "approval/request",
                json!({"jsonrpc": "2.0", "id": "a1", "result": {}}),
            ),
            routed(
                "item/delta",
                json!({"jsonrpc": "2.0", "method": "item/delta"}),
            ),
            "not json".to_owned(),
        ] {
            assert_eq!(answer(&text), None, "{text}");
        }
    }
}
