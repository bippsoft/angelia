# 0072. Bound signing requests

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-28, the signature verifies against the signers file of ADR 0076
- Amended: 2026-12-29, the request names the committer, whose email must be a user ID of the signing key under ADR 0076

## Context

[ADR 0020](0020-landing-flow.md) binds each signing request to a nonce, the tenant, the repository, the target ref and the expected parent, so a replayed approval or a substituted payload fails. [ADR 0067](0067-landing-commit.md) builds the landing commit and its payload on the daemon and leaves the request to issue #46. [ADR 0014](0014-observability-and-audit.md) records signing requests and their outcomes in the audit log from envelope metadata rather than payloads. [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) has the coordinator route, audit and enforce permissions from `routing` alone, since M5 encrypts the payload between client and daemon. The design lets the web client review but not sign, and [ADR 0005](0005-signed-fast-forward-landing-for-this-repository.md) reserves the signature for a human with their own key, so no Angelia program holds a signing key.

[ADR 0053](0053-desktop-app.md) connects the desktop app from Rust with `Authorization: Bearer` and no `Origin`, while the web client authenticates its WebSocket with the session cookie. A browser sends `Origin` on every WebSocket handshake and gives a page no way to set `Authorization` on one, so the coordinator can tell the two apart at the upgrade.

The audit log of [ADR 0038](0038-audit-log-schema-and-api.md) has `signing_requested`, `signing_completed` and `signing_declined`, and no action for a refusal.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Methods.** Three methods carry a landing to its signer.

| Method | Frame | Direction | Purpose |
| --- | --- | --- | --- |
| `landing/start` | request | client to daemon | Builds the landing commit and sends its signing request |
| `signing/request` | request | daemon to client | Carries the binding, the header and the payload to a signer |
| `signing/report` | notification | daemon to coordinator | Reports how the daemon judged the answer |

**Binding.** `landing/start` names the task, the approved tree, the target as a full ref under `refs/heads/`, the expected parent, the author, the committer and the message. The daemon refuses a target outside `refs/heads/` or one that `git check-ref-format` refuses as invalid params, and it builds the commit as ADR 0067 describes. The binding holds a nonce of 128 bits from the operating system's random source, written as 32 lowercase hexadecimal digits. It also holds the tenant of the request, the repository of the workspace, the task, the target and the parent. The result of `landing/start` is that binding. The daemon keeps one pending request for each task, and a new start replaces the earlier request and any signed commit it kept for that task.

**Request.** `signing/request` carries the binding, the signature header of ADR 0067, the payload as text and the committer of the payload. Its JSON-RPC id and its `routing.request` are the nonce, and its routing names no client. A client that signs answers with the binding unchanged and the armored signature, and a client that declines answers with an error.

**Judgment on the daemon.** The first answer that names a pending nonce consumes it, whatever it holds. The daemon accepts it only when its id and `routing.request` both name the nonce, its tenant is the binding's, its binding equals the one sent, its signature fits the header as `LandingCommit::signed` requires, and the signature verifies against a key of the daemon's signers file that holds the committer email as a user ID under [ADR 0076](0076-verified-landing-by-fast-forward.md). A decline ends the request as declined. Any other answer, and any answer to a nonce that is not pending, is rejected. A request expires after 15 minutes. The daemon lands the signed commit of an accepted answer under ADR 0076 and sends `signing/report` with the nonce, the outcome `signed`, `declined` or `rejected`, and the reason.

**Relay on the coordinator.** A connection is native when its upgrade presented `Authorization: Bearer` and no `Origin` header. `ClientConnections` records it, and `Router` gains `to_signers`, which delivers to the native clients of the tenant. The coordinator relays a `signing/request` from a daemon only to them, after clearing `routing.client`. It refuses a request whose `routing.request` is not a nonce of that form, a nonce it relayed in the last 15 minutes, and a request beyond five relayed for the same daemon in any five minutes. It answers a request beyond the limit with an error under the request's own routing, so the daemon drops it. A replayed nonce gets no answer, since the request first relayed under it stays open. An answer from a client passes to the daemon only when it comes from a native connection, names in `routing.request` a nonce that the daemon in `routing.daemon` sent in the tenant within 15 minutes, and is the first answer to it. The coordinator drops every other answer, as it drops any refused answer under ADR 0051. These checks read `routing` alone. The coordinator reads the payload of `signing/report` only, since it is that notification's receiver.

**Audit.** The coordinator appends one event per step, with the signing request under its nonce as the subject.

| Step | Action | Actor |
| --- | --- | --- |
| A request is relayed | `signing_requested` | the daemon |
| A request is refused | `signing_rejected` | the daemon |
| An answer is refused | `signing_rejected` | the user of the connection |
| A report settles a request | `signing_completed`, `signing_declined` or `signing_rejected` | the user who answered, or the daemon without one |

Migration `0008_signing_rejected.sql` adds `signing_rejected` in both backends. A request settles once, and the coordinator drops a later report for it.

**Key.** Neither the daemon nor the coordinator holds a signing key. The signature comes from the client, and the daemon verifies it against the keys its operator listed before it accepts the answer, under ADR 0076.

## Consequences

The web client never receives a signing request, and an answer from it never reaches a daemon, whatever its script does. The checks on the daemon and on the coordinator are independent. A coordinator that passes an altered answer still meets the daemon's comparison, and a daemon that sends requests too often still meets the coordinator's limit. A payload altered on its way to the signer yields a signature over other bytes, which the verification of ADR 0076 refuses.

What the coordinator checks and audits stays readable after M5 encrypts payloads, since its checks read `routing` and the outcome arrives in a notification addressed to it. A report names the outcome as the daemon judged it, so a `signing_completed` row means the daemon accepted the answer and its signature verified against a key of the daemon's signers file.

Both sides keep their requests in memory. A restart of the daemon rejects every answer to the requests it held, and a restart of the coordinator forgets the relayed nonces and the rate window. A daemon and its signer must reach the same replica, as ADR 0051 already requires until M5. A request that expires unanswered settles on neither side and leaves only its `signing_requested` event. An event whose actor is a user leaves `daemon_id` empty, since ADR 0038 fills that column from a daemon actor or subject, so a reader finds the daemon on the `signing_requested` event of the same nonce.

The desktop app answers `signing/request` once issues #63 and #64 add the signing screen and the `gpg` signer. Until then no client answers, and each request expires.

ADR 0038 is amended to add `signing_rejected`, and ADR 0051 is amended for the routing of `signing/request` and `signing/report`.
