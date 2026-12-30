# 0089. Delivery of approvals and questions

- Status: Accepted
- Date: 2026-12-29

## Context

[ADR 0070](0070-claude-code-sessions.md) has the daemon send each `approval/request` and `ask/request` to every client of the tenant and act on the first response, and [ADR 0008](0008-wire-protocol.md) says the same of any request that several clients show. [ADR 0086](0086-approval-dock-and-ask-form.md) records the fault in that rule. A client of the tenant without a handler for the method answers method not found, and the daemon takes that error as the user's answer. A CLI or an older client can therefore deny an approval or drop a question without a person deciding. Issue #186 asks that only a result answer a request, and that a record say whether the coordinator narrows delivery or the daemon ignores errors.

The coordinator routes by `routing` alone under [ADR 0051](0051-routing-between-clients-and-daemons.md) and never decodes a payload, so it cannot tell an error answer from a result. A client connection declares nothing about the methods it handles. Declaring them would need a new member on every connection and a coordinator that filters requests on it.

No other tool's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Only a result answers.** The daemon takes the first answer with a result to each request it sent to the clients. It logs an error answer from a client with the client connection, the method and the error code, and the request keeps waiting for another client. The rule covers `approval/request` and `ask/request`, which are the requests a session sends to the clients. A request to the coordinator, such as `rule/match`, still takes an error as its answer, since only the coordinator answers it. `signing/request` keeps the rule of [ADR 0072](0072-bound-signing-requests.md), under which the first answer that names the nonce consumes it.

**Delivery stays as it is.** The coordinator still passes each request to every client of the tenant, and no client declares the methods it handles. The daemon's rule needs no protocol change, and it also holds for a client that declares a handler and then fails in it.

**Answers that still decide.** A result that names an option or a scope the request did not offer, or a result that does not decode, still answers the request and denies the call, as ADR 0070 and [ADR 0071](0071-codex-adapter.md) describe. Such a client claims to answer, while an error claims nothing.

## Consequences

A client without a handler no longer answers for the user, so the web client, the desktop app and a CLI can share a tenant. A request that only errors reach waits until another client answers it or until the 24 hours of [ADR 0074](0074-permission-prompts-within-the-tool-timeout.md) end, and the daemon then withdraws it as it withdraws any unanswered prompt. A client that means to decline sends a denying option.

The coordinator still records the user of every answer to an `approval/request` that passes it, an error answer included, under the client connection and the request id of [ADR 0081](0081-approval-rules-on-the-coordinator.md). The daemon's `approval/report` names the client whose result it took, so the coordinator attributes the answer to the user of that connection. The record of an error answer expires unused after 10 minutes.

The daemon's unit tests answer a request with method not found from one client and with a result from a second. They check that the request still waits after the error and that the answer names the second client. The Claude adapter's tests do the same through the fake agent for an approval and for a question.

ADR 0008, ADR 0051, ADR 0070, ADR 0071 and ADR 0086 are amended to match.
