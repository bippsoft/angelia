//! Wire protocol types shared by `angelia-daemon`, `angelia-coordinator` and the clients.
//!
//! All three programs speak JSON-RPC 2.0 over WebSocket under ADR 0008. Each
//! WebSocket text frame carries one [`Envelope`], and the envelope carries one
//! JSON-RPC [`Message`] as its payload.
//!
//! ```json
//! {
//!   "version": 1,
//!   "routing": {
//!     "tenant": "acme",
//!     "daemon": "devbox-1",
//!     "thread": "th-01",
//!     "kind": "turn/start"
//!   },
//!   "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
//!   "payload": {
//!     "jsonrpc": "2.0",
//!     "id": 7,
//!     "method": "turn/start",
//!     "params": { "prompt": "fix the build" }
//!   }
//! }
//! ```
//!
//! The envelope keeps routing metadata in `routing` and the frame in
//! `payload`, so M5 can encrypt the payload between client and daemon under
//! ADR 0013 while the coordinator still routes on `routing`. The `traceparent`
//! member carries trace context across processes under ADR 0014.
//!
//! # Protocol decisions
//!
//! The section "The v1 envelope" of [ADR 0008] is the source of truth for the
//! envelope rules, and a change to them amends that record first. This list
//! summarizes them for readers of the crate.
//!
//! - **Message kind.** `routing.kind` is the JSON-RPC method of the payload
//!   frame, and a response carries the method of the request it answers.
//!   [`Envelope::frame`] rejects a request or notification whose method
//!   differs from the kind, since the coordinator checks permissions against
//!   the kind.
//! - **Nested routing.** [`Routing`] is a nested `routing` object beside
//!   `payload`, so the payload stays raw JSON text.
//! - **Tenant.** `tenant` is required, and a single-tenant deployment uses one
//!   fixed tenant id. `daemon` and `thread` are omitted when a message
//!   concerns no daemon or no thread.
//! - **Unknown members.** The envelope ignores members it does not know, so
//!   an optional member can arrive within v1. A member that older peers must
//!   not ignore needs a new protocol version. JSON-RPC frames reject unknown
//!   members, because JSON-RPC 2.0 fixes their shape.
//! - **Reply routing.** The coordinator names the sending client
//!   connection in `routing.client`, and a client names its JSON-RPC id in
//!   `routing.request`. A daemon keeps both on its answer, so the
//!   coordinator routes replies without reading the payload, as ADR 0051
//!   records.
//! - **Not in v1.** Batch arrays, requests with a `null` id and W3C
//!   `tracestate` are not supported.
//! - **Version mismatch.** A receiver answers an envelope from a version it
//!   does not speak with an [`error_code::UNSUPPORTED_VERSION`] error whose
//!   data is an [`UnsupportedVersionData`], and does not drop it.
//!
//! Two details belong to this crate alone. [`TenantId`], [`DaemonId`],
//! [`ThreadId`] and [`ClientId`] are strings with no format enforced, so
//! storage under ADR 0010 can choose a scheme later. A request id is an
//! `i64` or a string.
//!
//! [ADR 0008]: https://github.com/bippsoft/angelia/blob/main/docs/adr/0008-wire-protocol.md
//!
//! # Sessions
//!
//! Inside the frames, a session follows the Thread, Turn and Item model of
//! ADR 0008. [`session`] holds the model, [`approval`] the tool approvals the
//! daemon requests under ADR 0019, [`ask`] the agent's questions,
//! [`method`] the JSON-RPC methods that carry them, [`repository`] the
//! repositories a daemon holds under ADR 0055, [`task`] the tasks the
//! coordinator stores and pushes to clients, [`workspace`] the task
//! workspaces a daemon makes under ADR 0057, [`environment`] the task
//! environments it resolves under ADR 0061 and ADR 0062, [`signing`] the
//! signing requests of a landing under ADR 0072, and [`review`] the review
//! comments a daemon keeps and sends to the agent under ADR 0075, and
//! [`harness`] the agents a daemon offers with their models, thinking
//! levels and modes under ADR 0060. The
//! section "Sessions in v1" of [ADR 0008] records the rules these modules
//! follow.
//!
//! - **Unknown members.** Params and results ignore members they do not
//!   know, as the envelope does, so a later v1 build can add an optional
//!   member.
//! - **Closed values.** An unknown status, scope or option kind fails to
//!   decode. Two values are open. An unknown item kind decodes as
//!   [`session::ItemContent::Unsupported`], and an unknown tool kind as
//!   [`session::ToolKind::Other`].
//! - **Approvals.** A request lists every scope the daemon accepts, and the
//!   response echoes one of them unchanged.
//!
//! # Schemas
//!
//! Every public type implements [`schemars::JsonSchema`] for the code
//! generation in #18. [`Payload`] has the schema of any JSON value, which
//! #18 may narrow to the frame schema while payloads stay plaintext.

pub mod agent;
pub mod approval;
pub mod ask;
mod envelope;
pub mod environment;
pub mod harness;
pub mod jsonrpc;
pub mod method;
pub mod repository;
pub mod review;
pub mod session;
pub mod signing;
pub mod task;
pub mod workspace;

pub use envelope::{
    ClientId, DaemonId, Envelope, Payload, ProtocolVersion, Routing, TenantId, ThreadId,
    UnsupportedVersionData,
};
pub use jsonrpc::{
    ErrorObject, FrameError, Id, JsonRpcVersion, Message, Notification, Outcome, Params, Request,
    Response, error_code,
};

/// Why a message could not be decoded.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    /// The text is not JSON, or does not have the shape of an envelope.
    #[error("invalid message: {0}")]
    Json(#[from] serde_json::Error),
    /// The envelope declares a protocol version this build does not speak.
    #[error(
        "unsupported protocol version {found}, this build speaks {}",
        ProtocolVersion::CURRENT
    )]
    UnsupportedVersion {
        /// The version number the envelope declared.
        found: u64,
    },
    /// The payload is not a valid JSON-RPC 2.0 frame.
    #[error("malformed JSON-RPC frame: {0}")]
    Frame(#[from] FrameError),
    /// The payload method differs from the routing kind.
    #[error("routing kind `{kind}` does not match payload method `{method}`")]
    KindMismatch {
        /// The kind named in the routing metadata.
        kind: String,
        /// The method named in the payload frame.
        method: String,
    },
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_PKG_NAME"), "angelia-protocol");
    }
}
