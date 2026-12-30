# 0008. Wire protocol

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-23, TypeScript rendered from the JSON Schema under ADR 0037
- Amended: 2026-12-23, single-tenant id and the version mismatch answer under ADR 0043
- Amended: 2026-12-23, reply routing through `routing.client` and `routing.request` under ADR 0051
- Amended: 2026-12-29, only a result answers an approval or a question under ADR 0089

## Context

The daemon talks to the coordinator, and clients talk to the coordinator. Daemons sit behind NAT on development hosts that should expose no inbound ports. The protocol has to carry streamed agent output, approval requests that originate on the server side, terminals and diffs, and it has to survive version skew between programs released at different times.

## Decision

One protocol serves both connections. It is JSON-RPC 2.0 over WebSocket.

- The Rust types in `angelia-protocol` are the source of truth. `schemars` generates the JSON Schema, and the `xtask` crate renders the TypeScript in `packages/protocol` from that schema, as [ADR 0037](0037-protocol-code-generation.md) records. `xtask` regenerates both, and CI fails on drift.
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
- **Tenant.** `routing.tenant` is required on every message. A single-tenant deployment uses one fixed tenant id, so routing and audit follow one path in both kinds of deployment and M5 adds tenants without a protocol change. That id is `default`, which `angelia_coordinator::tenant` defines and the coordinator returns at login, as [ADR 0043](0043-client-server-and-websocket-transport.md) records. `daemon` and `thread` are omitted when a message concerns no daemon or no thread.
- **Version mismatch.** A receiver answers an envelope from a protocol version it does not speak and does not drop it. The answer is a current-version envelope whose payload is an error response with code -32000 and data naming the version found and the versions supported, so a client on another version can tell its user.
- **Unknown members.** A reader ignores envelope members it does not know, so a later v1 build can add an optional member without breaking older peers. A member that older peers must not ignore, such as a marker that the payload is encrypted, needs a new protocol version. JSON-RPC frames reject members that JSON-RPC 2.0 does not define, since that specification fixes their shape.
- **Reply routing.** The coordinator names the client connection in `routing.client` on every message it passes from a client to a daemon, and a client names the JSON-RPC id of each request for a daemon in `routing.request`. A daemon keeps both on its answer, so the coordinator routes the answer, and answers for a daemon it cannot reach, without reading the payload. [ADR 0051](0051-routing-between-clients-and-daemons.md) records the rules. Both members are optional, so under the rule on unknown members they stay within v1.
- **Not in v1.** JSON-RPC batch arrays are not supported, so each envelope carries exactly one frame. A request with a `null` id is rejected, although JSON-RPC 2.0 only discourages it. Trace context is the W3C `traceparent` alone, and `tracestate` can follow as an optional member.

### Sessions in v1

The rules below settle the session model inside the payload where [ADR 0015](0015-claude-code-integration.md), [ADR 0016](0016-codex-integration.md), [ADR 0019](0019-agent-permissions-and-approval-rules.md) and [ADR 0026](0026-chat-surface.md) leave it open.

- **Methods.** A client calls `thread/read`, `turn/start` and `turn/interrupt` on the daemon. The daemon reports progress with the notifications `turn/started`, `turn/completed`, `item/started`, `item/updated` and `item/delta`, and it asks the user with the requests `approval/request` and `ask/request`. Each name is the `routing.kind` of its envelope. The thread is `routing.thread`, so params do not repeat it.
- **Items.** An item has an id, a status and content tagged by `type`. The kinds are user message, agent message, thinking, tool call, diff, todo list, approval and ask form, one for each card in ADR 0026. `item/updated` replaces the whole item, and `item/delta` appends text to a message, a thinking block or tool output.
- **ACP vocabulary.** Item status uses the ACP tool call statuses `pending`, `in_progress`, `completed` and `failed`. Tool kinds and approval option kinds use the ACP values as well.
- **Unknown members and values.** Params and results ignore members they do not know, as the envelope does. Enumerated values are closed, so an unknown status or scope fails to decode, with two exceptions. An unknown item kind decodes as unsupported, so a later v1 build can add a kind and an older client shows a placeholder card. An unknown tool kind decodes as `other`.
- **Approval options and scopes.** An approval request carries two separate lists. The options are the vendor's own, passed through with an id the adapter maps back. The scopes are Angelia's. `once` creates no rule, `task` stores a rule for the current task, and `repository` stores one for the repository and the user, as ADR 0019 describes. Each rule scope names a target, which is the same tool with the same input, the tool on one file, or the tool under one directory. The same-input target covers commands, which have no path.
- **Echoed answers.** The request lists every concrete scope the daemon accepts, and the response names one option id and echoes one scope unchanged. The daemon rejects an answer that names anything it did not offer, so a client cannot widen a rule.
- **Recorded answers.** Every approval and every set of questions is also an item in the thread. A rule that answers at once produces an approval item whose decision names the rule, and no request is sent. When several clients show the same request, the daemon acts on the first response and ignores later ones, and the `item/updated` that records the answer tells the other clients to close it. A request the daemon withdraws, such as on an interrupted turn, leaves its item `failed`.

  **Amendment under ADR 0089.** [ADR 0089](0089-delivery-of-approvals-and-questions.md) has the daemon act on the first response with a result to an approval or a set of questions. An error response is logged and leaves the request waiting for another client.

## Consequences

Clients written in any language can use the generated schema. A daemon needs only outbound connectivity. Load balancing the coordinator is planned for in [ADR 0009](0009-load-balancing-readiness.md). Within v1 the envelope grows only by optional members that older peers can safely ignore, and any other change to it needs a new protocol version.
