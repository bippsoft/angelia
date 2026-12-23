# 0008. Wire protocol

- Status: Accepted
- Date: 2026-12-19

## Context

The daemon talks to the coordinator, and clients talk to the coordinator. Daemons sit behind NAT on development hosts that should expose no inbound ports. The protocol has to carry streamed agent output, approval requests that originate on the server side, terminals and diffs, and it has to survive version skew between programs released at different times.

## Decision

One protocol serves both connections. It is JSON-RPC 2.0 over WebSocket.

- The Rust types in `angelia-protocol` are the source of truth. `schemars` generates the JSON Schema, and `ts-rs` or `specta` generates the TypeScript in `packages/protocol`. The `xtask` crate regenerates both, and CI fails on drift.
- Sessions are modeled as Thread, Turn and Item. Approvals are requests the server sends to the client.
- Where a concept exists in ACP, we reuse its session and update vocabulary, so ACP agents pass through with little translation.
- Every message carries a protocol version. The protocol version is numbered apart from the product version, and CI checks backward compatibility against the last published schema.
- The envelope separates routing metadata from payload from version 1, so the payload can later be encrypted end to end without a protocol change, as [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) describes.
- The daemon dials out to the coordinator and authenticates with a token minted at enrollment. mTLS comes later.
- The coordinator is the source of truth for tasks, tenancy and audit. The daemon is the source of truth for workspace state.

### The v1 envelope

Each WebSocket text frame carries one envelope with the members `version`, `routing`, an optional `traceparent` and `payload`, and the payload carries one JSON-RPC 2.0 frame. The rules below settle the shape of the envelope where [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) and [ADR 0014](0014-observability-and-audit.md) leave it open.

- **Message kind.** `routing.kind` is the JSON-RPC method of the frame in the payload, and a response carries the method of the request it answers. The coordinator checks permissions against the kind, so a receiver rejects a request or notification whose method differs from it. Without that check a sender could pass the coordinator under a harmless kind and invoke a privileged method.
- **Nested routing.** The routing members `tenant`, `daemon`, `thread` and `kind` sit in a `routing` object beside `payload`, not at the top level of the envelope. The part that M5 leaves readable is then one member, and the payload can stay raw JSON text that relays pass on without parsing it.
- **Tenant.** `routing.tenant` is required on every message. A single-tenant deployment uses one fixed tenant id, so routing and audit follow one path in both kinds of deployment and M5 adds tenants without a protocol change. `daemon` and `thread` are omitted when a message concerns no daemon or no thread.
- **Unknown members.** A reader ignores envelope members it does not know, so a later v1 build can add an optional member without breaking older peers. A member that older peers must not ignore, such as a marker that the payload is encrypted, needs a new protocol version. JSON-RPC frames reject members that JSON-RPC 2.0 does not define, since that specification fixes their shape.
- **Reply routing.** Before M5 the coordinator matches a response to the requesting connection by the JSON-RPC id in the plaintext payload. Encryption hides that id, so a correlation member has to be added to `routing` before M5 encrypts payloads. Under the rule on unknown members that addition stays within v1.
- **Not in v1.** JSON-RPC batch arrays are not supported, so each envelope carries exactly one frame. A request with a `null` id is rejected, although JSON-RPC 2.0 only discourages it. Trace context is the W3C `traceparent` alone, and `tracestate` can follow as an optional member.

## Consequences

Clients written in any language can use the generated schema. A daemon needs only outbound connectivity. Load balancing the coordinator is planned for in [ADR 0009](0009-load-balancing-readiness.md). Within v1 the envelope grows only by optional members that older peers can safely ignore, and any other change to it needs a new protocol version.
