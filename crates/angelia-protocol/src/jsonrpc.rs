//! JSON-RPC 2.0 frames.
//!
//! A frame is one request, notification or response as defined by the
//! JSON-RPC 2.0 specification. Frames travel inside the payload of an
//! [`Envelope`](crate::Envelope), one frame per envelope. Batches, which the
//! specification sends as a JSON array, are not part of protocol v1.
//!
//! Decoding is strict. A frame must carry `"jsonrpc": "2.0"`, must have
//! exactly one of `method`, `result` and `error`, and must not carry members
//! the specification does not define. [`Message::from_json`] reports each
//! violation as a [`FrameError`].

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::DecodeError;

/// Error codes the JSON-RPC 2.0 specification reserves, and the Angelia
/// codes inside its range for implementation-defined server errors, which
/// runs from -32000 to -32099.
pub mod error_code {
    /// The receiver could not parse the frame as JSON.
    pub const PARSE_ERROR: i64 = -32700;
    /// The JSON is not a valid request object.
    pub const INVALID_REQUEST: i64 = -32600;
    /// The method does not exist or is not available.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// The method exists but the parameters are invalid.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The receiver failed while handling the call.
    pub const INTERNAL_ERROR: i64 = -32603;
    /// The envelope declares a protocol version the receiver does not speak.
    /// The `data` member is an
    /// [`UnsupportedVersionData`](crate::UnsupportedVersionData).
    pub const UNSUPPORTED_VERSION: i64 = -32000;
    /// The coordinator cannot reach the daemon a request names. The daemon
    /// is not connected to the replica the client reached, or it
    /// disconnected before it answered.
    pub const DAEMON_UNAVAILABLE: i64 = -32001;
    /// The daemon refused to register a repository, such as a jj repository
    /// that is not colocated with git. The `data` member is a
    /// [`RepositoryRefusedData`](crate::repository::RepositoryRefusedData).
    pub const REPOSITORY_REFUSED: i64 = -32002;
    /// No task of the session's tenant has the id a request names.
    pub const TASK_NOT_FOUND: i64 = -32003;
    /// The task's transition table does not allow the move from its current
    /// state to the requested one. The `data` member is a
    /// [`TaskTransitionRefused`](crate::task::TaskTransitionRefused).
    pub const TASK_TRANSITION_REFUSED: i64 = -32004;
    /// The daemon refused to create or remove a task workspace, such as a
    /// removal without `force` of a workspace that holds changes.
    pub const WORKSPACE_REFUSED: i64 = -32005;
    /// The `.envrc` of a task workspace has a SHA-256 the user has not
    /// approved for its repository, so the daemon did not run it. The `data`
    /// member is an
    /// [`EnvrcApprovalRequest`](crate::environment::EnvrcApprovalRequest).
    pub const ENVRC_UNAPPROVED: i64 = -32006;
    /// The daemon could not resolve the environment of a task or record an
    /// approval, such as a task without a workspace or a failing `direnv`.
    /// For a devShell whose build failed, the `data` member is an
    /// [`EnvironmentStatus`](crate::environment::EnvironmentStatus) in the
    /// `failed` state.
    pub const ENVIRONMENT_REFUSED: i64 = -32007;
    /// The daemon refused to start the agent of a task, such as with a flag
    /// that skips permissions while no sandbox tier backs the agent, or with
    /// no agent directory from its own closure.
    pub const AGENT_REFUSED: i64 = -32008;
    /// The review drafts of a task changed since the revision a save or a
    /// submit names. The `data` member is the current
    /// [`Review`](crate::review::Review).
    pub const REVIEW_STALE: i64 = -32009;
    /// No approval rule of the tenant has the id `rule/revoke` names.
    pub const RULE_UNKNOWN: i64 = -32010;
    /// The daemon refused `landing/start` before it sent a signing request,
    /// since the committer email is a user ID of no key in its signers file,
    /// or that file cannot be read.
    pub const COMMITTER_REFUSED: i64 = -32011;
    /// The client's signer made no signature for a `signing/request`, since
    /// `gpg` refused, such as at a cancelled PIN entry, or gave none in time.
    /// The message says why, and the daemon reads the answer as a decline.
    pub const SIGNER_FAILED: i64 = -32013;
}

/// The `"jsonrpc": "2.0"` member every frame carries.
///
/// It serializes as the string `"2.0"` and deserializes from that string only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct JsonRpcVersion;

impl JsonRpcVersion {
    /// The only version string JSON-RPC 2.0 allows.
    pub const STR: &'static str = "2.0";
}

impl Serialize for JsonRpcVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(Self::STR)
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let version = Cow::<str>::deserialize(deserializer)?;
        if version == Self::STR {
            Ok(Self)
        } else {
            Err(de::Error::custom(FrameError::JsonRpcVersion))
        }
    }
}

impl JsonSchema for JsonRpcVersion {
    fn schema_name() -> Cow<'static, str> {
        "JsonRpcVersion".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "const": "2.0" })
    }
}

/// A request id, which JSON-RPC 2.0 allows to be a number or a string.
///
/// Numbers are integers that fit in an `i64`, since the specification says
/// ids should not carry fractional parts. A request with a `null` id is
/// rejected, while a response may carry a `null` id as the specification
/// requires when the request id could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Id {
    /// An integer id.
    Number(i64),
    /// A string id.
    String(String),
}

impl From<i64> for Id {
    fn from(id: i64) -> Self {
        Self::Number(id)
    }
}

impl From<&str> for Id {
    fn from(id: &str) -> Self {
        Self::String(id.to_owned())
    }
}

impl From<String> for Id {
    fn from(id: String) -> Self {
        Self::String(id)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(id) => write!(f, "{id}"),
            Self::String(id) => write!(f, "{id:?}"),
        }
    }
}

/// Parameters of a request or notification, which JSON-RPC 2.0 requires to
/// be an array or an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Params {
    /// Positional parameters.
    Array(Vec<Value>),
    /// Named parameters.
    Object(Map<String, Value>),
}

/// A call that expects a response.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Request {
    /// Always `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// The id the response echoes.
    pub id: Id,
    /// The method to call.
    pub method: String,
    /// The method parameters, omitted when the method takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Params")]
    pub params: Option<Params>,
}

impl Request {
    /// Builds a request frame.
    pub fn new(id: impl Into<Id>, method: impl Into<String>, params: Option<Params>) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id: id.into(),
            method: method.into(),
            params,
        }
    }
}

/// A call that expects no response.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Notification {
    /// Always `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// The method to call.
    pub method: String,
    /// The method parameters, omitted when the method takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Params")]
    pub params: Option<Params>,
}

impl Notification {
    /// Builds a notification frame.
    pub fn new(method: impl Into<String>, params: Option<Params>) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            method: method.into(),
            params,
        }
    }
}

/// The answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(extend("unevaluatedProperties" = false))]
pub struct Response {
    /// Always `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// The id of the request this answers. It is `null` only in an error
    /// response to a request whose id could not be read.
    #[schemars(with = "ResponseIdSchema")]
    pub id: Option<Id>,
    /// The result or the error.
    #[serde(flatten)]
    pub outcome: Outcome,
}

impl Response {
    /// Builds a successful response.
    pub fn result(id: impl Into<Id>, result: Value) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id: Some(id.into()),
            outcome: Outcome::Result(result),
        }
    }

    /// Builds an error response. Pass `None` as the id only when the request
    /// id could not be read.
    pub fn error(id: Option<Id>, error: ErrorObject) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id,
            outcome: Outcome::Error(error),
        }
    }
}

/// The schema of [`Response::id`], which is required but may be `null`. A
/// plain `Option<Id>` would make the member optional in the schema.
struct ResponseIdSchema;

impl JsonSchema for ResponseIdSchema {
    fn schema_name() -> Cow<'static, str> {
        "ResponseId".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let id = generator.subschema_for::<Id>();
        json_schema!({ "anyOf": [id, { "type": "null" }] })
    }
}

/// Whether a [`Response`] carries a result or an error. On the wire this is
/// the `result` or `error` member of the response object.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub enum Outcome {
    /// The method succeeded with this value, which may be `null`.
    #[serde(rename = "result")]
    Result(Value),
    /// The method failed.
    #[serde(rename = "error")]
    Error(ErrorObject),
}

/// The `error` member of a failed [`Response`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ErrorObject {
    /// One of the [`error_code`] values or an application code.
    pub code: i64,
    /// A short description of the error.
    pub message: String,
    /// Further detail defined by the method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ErrorObject {
    /// Builds an error object without data.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// Any JSON-RPC 2.0 frame.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Message {
    /// A call that expects a response.
    Request(Request),
    /// A call that expects no response.
    Notification(Notification),
    /// The answer to a request.
    Response(Response),
}

impl Message {
    /// Decodes one frame from JSON text, reporting a malformed frame as
    /// [`DecodeError::Frame`].
    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        let value: Value = serde_json::from_str(json)?;
        Ok(Self::from_value(value)?)
    }

    /// Decodes one frame from a parsed JSON value.
    pub fn from_value(value: Value) -> Result<Self, FrameError> {
        let Value::Object(mut members) = value else {
            return Err(FrameError::NotAnObject);
        };

        if members.remove("jsonrpc") != Some(Value::String(JsonRpcVersion::STR.to_owned())) {
            return Err(FrameError::JsonRpcVersion);
        }
        let id = members.remove("id");
        let method = members.remove("method");
        let params = members.remove("params");
        let result = members.remove("result");
        let error = members.remove("error");
        if let Some(member) = members.keys().next() {
            return Err(FrameError::UnknownMember(member.clone()));
        }

        match (method, result, error) {
            (Some(method), None, None) => {
                let Value::String(method) = method else {
                    return Err(FrameError::InvalidMethod);
                };
                let params = params.map(parse_params).transpose()?;
                match id {
                    None => Ok(Self::Notification(Notification {
                        jsonrpc: JsonRpcVersion,
                        method,
                        params,
                    })),
                    Some(id) => Ok(Self::Request(Request {
                        jsonrpc: JsonRpcVersion,
                        id: parse_id(id)?.ok_or(FrameError::NullRequestId)?,
                        method,
                        params,
                    })),
                }
            }
            (None, Some(result), None) => {
                reject_params(params.as_ref())?;
                let id = parse_id(id.ok_or(FrameError::MissingId)?)?;
                Ok(Self::Response(Response {
                    jsonrpc: JsonRpcVersion,
                    id: Some(id.ok_or(FrameError::NullResultId)?),
                    outcome: Outcome::Result(result),
                }))
            }
            (None, None, Some(error)) => {
                reject_params(params.as_ref())?;
                let id = parse_id(id.ok_or(FrameError::MissingId)?)?;
                Ok(Self::Response(Response {
                    jsonrpc: JsonRpcVersion,
                    id,
                    outcome: Outcome::Error(parse_error_object(error)?),
                }))
            }
            (None, None, None) => Err(FrameError::NoMethodOrOutcome),
            _ => Err(FrameError::Ambiguous),
        }
    }

    /// The method a request or notification calls, or `None` for a response.
    pub fn method(&self) -> Option<&str> {
        match self {
            Self::Request(request) => Some(&request.method),
            Self::Notification(notification) => Some(&notification.method),
            Self::Response(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_value(Value::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// Implements `Deserialize` for one frame type by decoding a [`Message`] and
/// requiring the matching variant.
macro_rules! deserialize_variant {
    ($frame:ident, $expected:literal) => {
        impl<'de> Deserialize<'de> for $frame {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                match Message::deserialize(deserializer)? {
                    Message::$frame(frame) => Ok(frame),
                    _ => Err(de::Error::custom(concat!(
                        "expected a JSON-RPC ",
                        $expected
                    ))),
                }
            }
        }
    };
}

deserialize_variant!(Request, "request");
deserialize_variant!(Notification, "notification");
deserialize_variant!(Response, "response");

fn parse_id(id: Value) -> Result<Option<Id>, FrameError> {
    match id {
        Value::Null => Ok(None),
        Value::String(id) => Ok(Some(Id::String(id))),
        Value::Number(id) => id
            .as_i64()
            .map(|id| Some(Id::Number(id)))
            .ok_or(FrameError::InvalidId),
        _ => Err(FrameError::InvalidId),
    }
}

fn parse_params(params: Value) -> Result<Params, FrameError> {
    match params {
        Value::Array(params) => Ok(Params::Array(params)),
        Value::Object(params) => Ok(Params::Object(params)),
        _ => Err(FrameError::ParamsNotStructured),
    }
}

fn reject_params(params: Option<&Value>) -> Result<(), FrameError> {
    match params {
        Some(_) => Err(FrameError::Ambiguous),
        None => Ok(()),
    }
}

fn parse_error_object(error: Value) -> Result<ErrorObject, FrameError> {
    let Value::Object(mut members) = error else {
        return Err(FrameError::InvalidErrorObject);
    };
    let code = members.remove("code").as_ref().and_then(Value::as_i64);
    let message = match members.remove("message") {
        Some(Value::String(message)) => Some(message),
        _ => None,
    };
    let data = members.remove("data");
    match (code, message, members.is_empty()) {
        (Some(code), Some(message), true) => Ok(ErrorObject {
            code,
            message,
            data,
        }),
        _ => Err(FrameError::InvalidErrorObject),
    }
}

/// Why a JSON value is not a valid JSON-RPC 2.0 frame.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The frame is not a JSON object. A batch array lands here, since v1
    /// does not support batches.
    #[error("a frame must be a JSON object")]
    NotAnObject,
    /// The `jsonrpc` member is missing or is not the string `"2.0"`.
    #[error("the `jsonrpc` member must be the string \"2.0\"")]
    JsonRpcVersion,
    /// The frame carries a member JSON-RPC 2.0 does not define.
    #[error("unknown member `{0}`")]
    UnknownMember(String),
    /// The frame has none of `method`, `result` and `error`.
    #[error("a frame needs a `method`, a `result` or an `error`")]
    NoMethodOrOutcome,
    /// The frame mixes request and response members, or carries both
    /// `result` and `error`.
    #[error("a frame must be exactly one of a request, a notification and a response")]
    Ambiguous,
    /// The `method` member is not a string.
    #[error("`method` must be a string")]
    InvalidMethod,
    /// The `params` member is neither an array nor an object.
    #[error("`params` must be an array or an object")]
    ParamsNotStructured,
    /// The `id` member is neither an integer nor a string.
    #[error("`id` must be an integer or a string")]
    InvalidId,
    /// A request carries a `null` id.
    #[error("a request id must not be null")]
    NullRequestId,
    /// A response has no `id` member.
    #[error("a response must carry an `id`")]
    MissingId,
    /// A successful response carries a `null` id.
    #[error("a successful response must carry the request id")]
    NullResultId,
    /// The `error` member lacks an integer `code` or a string `message`, or
    /// carries other members than `code`, `message` and `data`.
    #[error("`error` must have an integer `code`, a string `message` and an optional `data`")]
    InvalidErrorObject,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn round_trip(frame: &Message, wire: &Value) {
        assert_eq!(&serde_json::to_value(frame).unwrap(), wire);
        let text = serde_json::to_string(frame).unwrap();
        assert_eq!(&Message::from_json(&text).unwrap(), frame);
        assert_eq!(&serde_json::from_str::<Message>(&text).unwrap(), frame);
    }

    fn named(params: Value) -> Option<Params> {
        match params {
            Value::Object(params) => Some(Params::Object(params)),
            _ => unreachable!("test params are objects"),
        }
    }

    #[test]
    fn request_with_number_id_round_trips() {
        let frame = Message::Request(Request::new(
            7,
            "thread/start",
            named(json!({"cwd": "/src"})),
        ));
        let wire =
            json!({"jsonrpc": "2.0", "id": 7, "method": "thread/start", "params": {"cwd": "/src"}});
        round_trip(&frame, &wire);
    }

    #[test]
    fn request_with_string_id_and_positional_params_round_trips() {
        let frame = Message::Request(Request::new(
            "req-1",
            "terminal/write",
            Some(Params::Array(vec![json!("ls\n")])),
        ));
        let wire = json!({"jsonrpc": "2.0", "id": "req-1", "method": "terminal/write", "params": ["ls\n"]});
        round_trip(&frame, &wire);
    }

    #[test]
    fn request_without_params_round_trips() {
        let frame = Message::Request(Request::new(1, "daemon/list", None));
        round_trip(
            &frame,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "daemon/list"}),
        );
    }

    #[test]
    fn notification_round_trips() {
        let frame = Message::Notification(Notification::new(
            "item/delta",
            named(json!({"text": "hi"})),
        ));
        let wire = json!({"jsonrpc": "2.0", "method": "item/delta", "params": {"text": "hi"}});
        round_trip(&frame, &wire);
    }

    #[test]
    fn result_response_round_trips() {
        let frame = Message::Response(Response::result(7, json!({"thread": "th-1"})));
        round_trip(
            &frame,
            &json!({"jsonrpc": "2.0", "id": 7, "result": {"thread": "th-1"}}),
        );
    }

    #[test]
    fn null_result_round_trips() {
        let frame = Message::Response(Response::result("a", Value::Null));
        round_trip(
            &frame,
            &json!({"jsonrpc": "2.0", "id": "a", "result": null}),
        );
    }

    #[test]
    fn error_response_round_trips() {
        let mut error = ErrorObject::new(error_code::METHOD_NOT_FOUND, "no such method");
        error.data = Some(json!({"method": "nope"}));
        let frame = Message::Response(Response::error(Some(Id::from(3)), error));
        let wire = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "error": {"code": -32601, "message": "no such method", "data": {"method": "nope"}},
        });
        round_trip(&frame, &wire);
    }

    #[test]
    fn error_response_with_null_id_round_trips() {
        let frame = Message::Response(Response::error(
            None,
            ErrorObject::new(error_code::PARSE_ERROR, "bad json"),
        ));
        let wire =
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "bad json"}});
        round_trip(&frame, &wire);
    }

    #[test]
    fn single_frame_types_deserialize_and_reject_other_kinds() {
        let request = r#"{"jsonrpc":"2.0","id":1,"method":"m"}"#;
        assert_eq!(
            serde_json::from_str::<Request>(request).unwrap(),
            Request::new(1, "m", None)
        );
        assert!(serde_json::from_str::<Notification>(request).is_err());
        assert!(serde_json::from_str::<Response>(request).is_err());
    }

    #[test]
    fn malformed_frames_are_rejected_with_typed_errors() {
        let cases = [
            (json!([]), FrameError::NotAnObject),
            (json!({"id": 1, "method": "m"}), FrameError::JsonRpcVersion),
            (
                json!({"jsonrpc": "1.0", "id": 1, "method": "m"}),
                FrameError::JsonRpcVersion,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "method": "m", "extra": 1}),
                FrameError::UnknownMember("extra".into()),
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1}),
                FrameError::NoMethodOrOutcome,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "method": "m", "result": 1}),
                FrameError::Ambiguous,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "result": 1, "error": {"code": 1, "message": "x"}}),
                FrameError::Ambiguous,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "result": 1, "params": []}),
                FrameError::Ambiguous,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "method": 5}),
                FrameError::InvalidMethod,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "method": "m", "params": 5}),
                FrameError::ParamsNotStructured,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "method": "m", "params": null}),
                FrameError::ParamsNotStructured,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1.5, "method": "m"}),
                FrameError::InvalidId,
            ),
            (
                json!({"jsonrpc": "2.0", "id": [1], "method": "m"}),
                FrameError::InvalidId,
            ),
            (
                json!({"jsonrpc": "2.0", "id": null, "method": "m"}),
                FrameError::NullRequestId,
            ),
            (
                json!({"jsonrpc": "2.0", "result": 1}),
                FrameError::MissingId,
            ),
            (
                json!({"jsonrpc": "2.0", "id": null, "result": 1}),
                FrameError::NullResultId,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "error": {"code": "x", "message": "m"}}),
                FrameError::InvalidErrorObject,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "error": {"code": 1}}),
                FrameError::InvalidErrorObject,
            ),
            (
                json!({"jsonrpc": "2.0", "id": 1, "error": {"code": 1, "message": "m", "x": 1}}),
                FrameError::InvalidErrorObject,
            ),
        ];
        for (wire, expected) in cases {
            let text = wire.to_string();
            match Message::from_json(&text) {
                Err(DecodeError::Frame(error)) => assert_eq!(error, expected, "{text}"),
                other => panic!("{text} decoded as {other:?}"),
            }
            assert!(serde_json::from_str::<Message>(&text).is_err(), "{text}");
        }
    }

    #[test]
    fn schema_matches_the_decoder() {
        let schema = serde_json::to_value(schemars::schema_for!(Message)).unwrap();
        let defs = &schema["$defs"];
        assert_eq!(defs["Response"]["required"], json!(["jsonrpc", "id"]));
        assert_eq!(
            defs["Response"]["properties"]["id"]["anyOf"],
            json!([{"$ref": "#/$defs/Id"}, {"type": "null"}])
        );
        assert_eq!(defs["Response"]["unevaluatedProperties"], json!(false));
        for frame in ["Request", "Notification"] {
            assert_eq!(
                defs[frame]["properties"]["params"]["$ref"],
                json!("#/$defs/Params"),
                "{frame}"
            );
            assert_eq!(defs[frame]["additionalProperties"], json!(false), "{frame}");
        }
    }

    #[test]
    fn invalid_json_is_a_json_error() {
        assert!(matches!(Message::from_json("{"), Err(DecodeError::Json(_))));
    }
}
