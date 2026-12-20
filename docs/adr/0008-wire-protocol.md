# 0008. Wire protocol

- Status: Accepted
- Date: 2026-12-19

## Context

The daemon talks to the coordinator, and clients talk to the coordinator. Daemons sit behind NAT on development hosts that should expose no inbound ports. The protocol has to carry streamed agent output, approval requests that originate on the server side, terminals and diffs, and it has to survive version skew between programs released at different times.

## Decision

One protocol serves both connections. It is JSON-RPC 2.0 over WebSocket.

- The Rust types in `angelia-protocol` are the source of truth. `schemars` generates the JSON Schema, and `ts-rs` or `specta` generates the TypeScript in `packages/protocol`. The `xtask` crate regenerates both, and CI fails on drift.
- Sessions are modelled as Thread, Turn and Item. Approvals are requests the server sends to the client.
- Where a concept exists in ACP, we reuse its session and update vocabulary, so ACP agents pass through with little translation.
- Every message carries a protocol version. The protocol version is numbered apart from the product version, and CI checks backward compatibility against the last published schema.
- The envelope separates routing metadata from payload from version 1, so the payload can later be encrypted end to end without a protocol change, as [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) describes.
- The daemon dials out to the coordinator and authenticates with a token minted at enrollment. mTLS comes later.
- The coordinator is the source of truth for tasks, tenancy and audit. The daemon is the source of truth for workspace state.

## Consequences

Clients written in any language can use the generated schema. A daemon needs only outbound connectivity. Load balancing the coordinator is planned for in [ADR 0009](0009-load-balancing-readiness.md).
