//! Rust types for the Codex App Server protocol, under ADR 0016 and ADR 0044.
//!
//! `xtask codex-codegen` renders every type from the JSON Schema that the
//! `codex` pinned in `nix/agents.nix` writes with `codex app-server
//! generate-json-schema`, and [`CODEX_VERSION`] names that version. The
//! schema is committed beside this crate in `schema/`, so a Codex bump shows
//! as a diff of the schema and of these types. The experimental surface is
//! left out, since the daemon never sets `experimentalApi` and the server
//! refuses experimental methods and fields without it.
//!
//! The App Server speaks JSON-RPC 2.0 without the `jsonrpc` member, one
//! object per line.
//!
//! - [`JSONRPCMessage`] reads any line as a request, a notification, a
//!   response or an error, with params and results as JSON values.
//! - [`ClientRequest`] and [`ClientNotification`] are what the daemon sends,
//!   tagged by `method`. Each request variant holds `id` and its params type,
//!   such as [`ThreadStartParams`]. The schema does not name the result
//!   type of a method. For most methods it is the type named after the
//!   params with `Response` in place of `Params`, such as
//!   [`ThreadStartResponse`].
//! - [`ServerRequest`] and [`ServerNotification`] are what the server sends.
//!   Approvals and questions arrive as server requests, such as
//!   [`CommandExecutionRequestApprovalParams`], and the daemon answers each
//!   with its response type, such as
//!   [`CommandExecutionRequestApprovalResponse`].
//!
//! # License
//!
//! The schema in `schema/` and the descriptions in the generated types are
//! Codex's own text, which OpenAI publishes under the Apache-2.0 license.
//! `schema/LICENSE` and `schema/NOTICE` are copied unchanged from the root of
//! the pinned Codex source, and `just codegen` refreshes them with the schema.
//! The renderer in `crates/xtask/src/rust.rs` and the rest of this crate are
//! Angelia's own code under Apache-2.0.
//!
//! A member outside the schema's `required` list is an `Option` and is left
//! out when it is `None`. Members the schema does not list are ignored when
//! reading.

// Enum sizes follow the protocol, and messages are decoded one at a time.
#[allow(clippy::large_enum_variant)]
#[rustfmt::skip]
mod generated;

pub use generated::*;
