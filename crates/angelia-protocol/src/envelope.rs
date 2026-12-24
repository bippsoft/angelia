//! The v1 envelope that wraps every message on the wire.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::{DecodeError, Id, Message};

/// The protocol version an envelope declares in its `version` member.
///
/// The protocol is numbered apart from the product under ADR 0008. This build
/// speaks only [`ProtocolVersion::V1`], and an envelope declaring any other
/// number fails to deserialize.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProtocolVersion {
    /// Protocol v1.
    V1,
}

impl ProtocolVersion {
    /// The version this build writes.
    pub const CURRENT: Self = Self::V1;

    /// The number this version has on the wire.
    pub const fn number(self) -> u64 {
        match self {
            Self::V1 => 1,
        }
    }

    /// Looks up a wire number, reporting an unknown one as
    /// [`DecodeError::UnsupportedVersion`].
    pub fn from_number(number: u64) -> Result<Self, DecodeError> {
        match number {
            1 => Ok(Self::V1),
            found => Err(DecodeError::UnsupportedVersion { found }),
        }
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.number())
    }
}

impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.number())
    }
}

impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_number(u64::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

impl JsonSchema for ProtocolVersion {
    fn schema_name() -> Cow<'static, str> {
        "ProtocolVersion".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "integer", "enum": [1] })
    }
}

/// The `data` of the [`UNSUPPORTED_VERSION`](crate::error_code::UNSUPPORTED_VERSION)
/// error a peer answers to an envelope whose version it does not speak.
///
/// The answer itself is a current-version envelope, so a client on another
/// version learns which versions the peer speaks and can tell its user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnsupportedVersionData {
    /// The version number the envelope declared.
    pub found: u64,
    /// Every version the peer speaks.
    pub supported: Vec<ProtocolVersion>,
}

impl UnsupportedVersionData {
    /// The data for an envelope that declared `found`.
    pub fn new(found: u64) -> Self {
        Self {
            found,
            supported: vec![ProtocolVersion::CURRENT],
        }
    }
}

/// Declares a string identifier that serializes as a bare JSON string.
macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Clone,
            Debug,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            serde::Serialize,
            serde::Deserialize,
            schemars::JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// The identifier as a string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

pub(crate) use string_id;

string_id! {
    /// The tenant a message belongs to. Each daemon belongs to exactly one.
    TenantId
}

string_id! {
    /// The daemon a message comes from or goes to.
    DaemonId
}

string_id! {
    /// The agent thread a message concerns.
    ThreadId
}

string_id! {
    /// One client connection to the coordinator, which the coordinator names.
    ClientId
}

/// The routing metadata of an envelope.
///
/// The coordinator routes, audits and enforces permissions from these fields
/// alone, since under ADR 0013 it cannot read the payload once M5 encrypts
/// it. Nothing in here may depend on payload content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Routing {
    /// The tenant the message belongs to. A single-tenant deployment uses one
    /// fixed tenant id under ADR 0008.
    pub tenant: TenantId,
    /// The daemon the message comes from or goes to, absent when the message
    /// is between a client and the coordinator only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon: Option<DaemonId>,
    /// The thread the message concerns, absent when it concerns none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// The message kind, which is the JSON-RPC method of the payload frame.
    /// A response carries the method of the request it answers.
    pub kind: String,
    /// The client connection the message comes from or goes to. The
    /// coordinator writes it on every message it passes from a client to a
    /// daemon, and the daemon names it again on its answer. A message from a
    /// daemon without it goes to every client of the tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientId>,
    /// The JSON-RPC id of the request the message is or answers. A client
    /// sets it on each request for a daemon and the daemon keeps it on the
    /// answer, so the coordinator can answer for a daemon it cannot reach
    /// without reading the payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
}

impl Routing {
    /// Routing for `kind` in `tenant` that names nothing else.
    pub fn new(tenant: TenantId, kind: impl Into<String>) -> Self {
        Self {
            tenant,
            daemon: None,
            thread: None,
            kind: kind.into(),
            client: None,
            request: None,
        }
    }
}

/// The opaque body of an envelope.
///
/// In v1 the payload is one JSON-RPC 2.0 frame as JSON. The envelope keeps the
/// payload as raw JSON text and does not parse it, so the coordinator can
/// relay it unchanged and M5 can put ciphertext in the same place.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Payload(Box<RawValue>);

impl Payload {
    /// Encodes a frame as a plaintext payload.
    pub fn from_frame(frame: &Message) -> Result<Self, serde_json::Error> {
        serde_json::value::to_raw_value(frame).map(Self)
    }

    /// The payload as JSON text, exactly as it arrived.
    pub fn as_str(&self) -> &str {
        self.0.get()
    }
}

impl PartialEq for Payload {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Payload {}

/// One message on the wire.
///
/// Each WebSocket text frame carries exactly one envelope. Members this build
/// does not know are ignored, so a later v1 build can add an optional member
/// without breaking older peers. A change older peers must not ignore needs a
/// new protocol version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Envelope {
    /// The protocol version, which every message carries.
    pub version: ProtocolVersion,
    /// Where the message goes and what it is.
    pub routing: Routing,
    /// The W3C Trace Context `traceparent` of the span that sent the message,
    /// such as `00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01`.
    /// The envelope does not validate it. A receiver that cannot parse it
    /// starts a new trace, as the W3C recommendation directs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
    /// The frame, opaque to routing.
    pub payload: Payload,
}

impl Envelope {
    /// Wraps a frame in a current-version envelope without trace context.
    pub fn new(routing: Routing, frame: &Message) -> Result<Self, serde_json::Error> {
        Ok(Self {
            version: ProtocolVersion::CURRENT,
            routing,
            traceparent: None,
            payload: Payload::from_frame(frame)?,
        })
    }

    /// Sets the `traceparent` of the envelope.
    #[must_use]
    pub fn with_traceparent(mut self, traceparent: impl Into<String>) -> Self {
        self.traceparent = Some(traceparent.into());
        self
    }

    /// Decodes an envelope from JSON text.
    ///
    /// The version is read before anything else, so an envelope from an
    /// unknown version fails with [`DecodeError::UnsupportedVersion`] even
    /// when the rest of its shape differs from v1. Any other shape error is
    /// [`DecodeError::Json`]. The payload is not parsed.
    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        struct VersionOnly {
            version: u64,
        }

        let VersionOnly { version } = serde_json::from_str(json)?;
        ProtocolVersion::from_number(version)?;
        Ok(serde_json::from_str(json)?)
    }

    /// Decodes the payload as a plaintext JSON-RPC frame.
    ///
    /// A request or notification whose method differs from `routing.kind` is
    /// rejected with [`DecodeError::KindMismatch`], since the coordinator
    /// checks permissions against the kind and a receiver must not act on a
    /// different method. A response is not checked, because it carries no
    /// method of its own.
    pub fn frame(&self) -> Result<Message, DecodeError> {
        let frame = Message::from_json(self.payload.as_str())?;
        if let Some(method) = frame.method()
            && method != self.routing.kind
        {
            return Err(DecodeError::KindMismatch {
                kind: self.routing.kind.clone(),
                method: method.to_owned(),
            });
        }
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{ErrorObject, FrameError, Notification, Params, Request, Response, error_code};

    const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    fn routing(kind: &str) -> Routing {
        Routing {
            daemon: Some("devbox-1".into()),
            thread: Some("th-01".into()),
            ..Routing::new("acme".into(), kind)
        }
    }

    fn round_trip(envelope: &Envelope) -> Envelope {
        let text = serde_json::to_string(envelope).unwrap();
        let decoded = Envelope::from_json(&text).unwrap();
        assert_eq!(&decoded, envelope);
        assert_eq!(&serde_json::from_str::<Envelope>(&text).unwrap(), envelope);
        decoded
    }

    #[test]
    fn envelope_serializes_routing_apart_from_payload() {
        let params = Params::Object(
            json!({"prompt": "fix the build"})
                .as_object()
                .unwrap()
                .clone(),
        );
        let frame = Message::Request(Request::new(7, "turn/start", Some(params)));
        let envelope = Envelope::new(routing("turn/start"), &frame)
            .unwrap()
            .with_traceparent(TRACEPARENT);
        let wire = json!({
            "version": 1,
            "routing": {"tenant": "acme", "daemon": "devbox-1", "thread": "th-01", "kind": "turn/start"},
            "traceparent": TRACEPARENT,
            "payload": {"jsonrpc": "2.0", "id": 7, "method": "turn/start", "params": {"prompt": "fix the build"}},
        });
        assert_eq!(serde_json::to_value(&envelope).unwrap(), wire);
        assert_eq!(round_trip(&envelope).frame().unwrap(), frame);
    }

    #[test]
    fn each_frame_type_round_trips_through_an_envelope() {
        let frames = [
            (
                "thread/start",
                Message::Request(Request::new("r1", "thread/start", None)),
            ),
            (
                "item/delta",
                Message::Notification(Notification::new("item/delta", None)),
            ),
            (
                "thread/start",
                Message::Response(Response::result("r1", json!({"ok": true}))),
            ),
            (
                "thread/start",
                Message::Response(Response::error(
                    Some("r1".into()),
                    ErrorObject::new(error_code::INVALID_PARAMS, "bad params"),
                )),
            ),
        ];
        for (kind, frame) in frames {
            let envelope = Envelope::new(routing(kind), &frame).unwrap();
            assert_eq!(round_trip(&envelope).frame().unwrap(), frame);
        }
    }

    #[test]
    fn optional_routing_members_are_omitted() {
        let frame = Message::Request(Request::new(1, "daemon/list", None));
        let routing = Routing::new("acme".into(), "daemon/list");
        let envelope = Envelope::new(routing, &frame).unwrap();
        let wire = serde_json::to_value(&envelope).unwrap();
        assert_eq!(
            wire["routing"],
            json!({"tenant": "acme", "kind": "daemon/list"})
        );
        assert!(wire.get("traceparent").is_none());
        round_trip(&envelope);
    }

    #[test]
    fn the_correlation_members_round_trip() {
        let frame = Message::Request(Request::new(7, "turn/start", None));
        let routing = Routing {
            client: Some("cl-1".into()),
            request: Some(Id::Number(7)),
            ..routing("turn/start")
        };
        let envelope = Envelope::new(routing, &frame).unwrap();
        let wire = serde_json::to_value(&envelope).unwrap();
        assert_eq!(wire["routing"]["client"], "cl-1");
        assert_eq!(wire["routing"]["request"], 7);
        round_trip(&envelope);
    }

    #[test]
    fn payload_is_kept_verbatim() {
        let text = r#"{"version":1,"routing":{"tenant":"t","kind":"m"},"payload":{ "jsonrpc" : "2.0", "method":"m" }}"#;
        let envelope = Envelope::from_json(text).unwrap();
        assert_eq!(
            envelope.payload.as_str(),
            r#"{ "jsonrpc" : "2.0", "method":"m" }"#
        );
    }

    #[test]
    fn unknown_envelope_members_are_ignored() {
        let text = r#"{"version":1,"routing":{"tenant":"t","kind":"m","later":1},"later":true,"payload":{"jsonrpc":"2.0","method":"m"}}"#;
        assert!(Envelope::from_json(text).unwrap().frame().is_ok());
    }

    #[test]
    fn unknown_protocol_version_is_rejected_with_a_typed_error() {
        let v2 = r#"{"version":2,"routing":{"tenant":"t","kind":"m"},"payload":{"jsonrpc":"2.0","method":"m"}}"#;
        assert!(matches!(
            Envelope::from_json(v2),
            Err(DecodeError::UnsupportedVersion { found: 2 })
        ));
        let other_shape = r#"{"version":9,"something":"else"}"#;
        assert!(matches!(
            Envelope::from_json(other_shape),
            Err(DecodeError::UnsupportedVersion { found: 9 })
        ));
        assert!(serde_json::from_str::<Envelope>(v2).is_err());
    }

    #[test]
    fn unsupported_version_data_names_the_versions_spoken() {
        assert_eq!(
            serde_json::to_value(UnsupportedVersionData::new(2)).unwrap(),
            json!({"found": 2, "supported": [1]})
        );
    }

    #[test]
    fn malformed_envelopes_are_json_errors() {
        let cases = [
            "not json",
            r#"{"routing":{"tenant":"t","kind":"m"},"payload":{}}"#,
            r#"{"version":"1","routing":{"tenant":"t","kind":"m"},"payload":{}}"#,
            r#"{"version":1,"routing":{"kind":"m"},"payload":{}}"#,
            r#"{"version":1,"routing":{"tenant":"t","kind":"m"}}"#,
        ];
        for text in cases {
            assert!(
                matches!(Envelope::from_json(text), Err(DecodeError::Json(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn malformed_payload_frame_is_rejected_with_a_typed_error() {
        let text = r#"{"version":1,"routing":{"tenant":"t","kind":"m"},"payload":{"jsonrpc":"2.0","id":1,"method":"m","result":1}}"#;
        let envelope = Envelope::from_json(text).unwrap();
        assert!(matches!(
            envelope.frame(),
            Err(DecodeError::Frame(FrameError::Ambiguous))
        ));
    }

    #[test]
    fn kind_must_match_the_payload_method() {
        let frame = Message::Request(Request::new(1, "landing/sign", None));
        let envelope = Envelope::new(routing("item/delta"), &frame).unwrap();
        match envelope.frame() {
            Err(DecodeError::KindMismatch { kind, method }) => {
                assert_eq!(
                    (kind.as_str(), method.as_str()),
                    ("item/delta", "landing/sign")
                );
            }
            other => panic!("decoded as {other:?}"),
        }
    }

    #[test]
    fn schema_describes_the_envelope() {
        let schema = schemars::schema_for!(Envelope);
        let schema: Value = serde_json::to_value(&schema).unwrap();
        let required = schema["required"].as_array().unwrap();
        for member in ["version", "routing", "payload"] {
            assert!(required.contains(&json!(member)), "{member} is required");
        }
        assert!(!required.contains(&json!("traceparent")));
        assert_eq!(
            schema["$defs"]["ProtocolVersion"],
            json!({"type": "integer", "enum": [1]})
        );
    }
}
