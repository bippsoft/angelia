# 0014. Observability and audit

- Status: Accepted
- Date: 2026-12-19

## Context

A request in Angelia crosses at least two processes. A prompt goes from a client to the coordinator, to a daemon, and into an agent, and an approval travels back the same way. Debugging that path needs correlated telemetry across processes. Separately, the product makes security claims about signing and approvals, and those claims need a record that can be shown to a user or an auditor. Operational logs are rotated, sampled and filtered, so they cannot serve as that record.

## Decision

All Rust programs use the `tracing` crate for logs and spans. An OTLP exporter is built in and switched on by configuration, so a deployment can send traces to any OpenTelemetry collector. With the exporter off, output goes to structured logs.

Every RPC carries a trace context in its envelope, so a span started on a client or coordinator continues on the daemon and in the agent adapter.

The audit log is a separate append-only table in the coordinator database, described in [ADR 0010](0010-coordinator-storage.md). It records signing requests and their outcomes, landings, approvals answered by a person, approvals answered automatically by a rule from [ADR 0019](0019-agent-permissions-and-approval-rules.md), daemon enrollment, and changes to roles and rules. Each row names the actor by the user id from [ADR 0035](0035-storage-trait-and-runtime-queries.md), the tenant, the daemon and the object affected. The coordinator never updates or deletes audit rows.

## Consequences

Tracing costs little when the exporter is off, and turning it on needs no rebuild. The audit log is queryable with the same storage layer as the rest of the coordinator and is covered by the dual-backend tests. Because audit rows reference envelope metadata and not payloads, the audit log keeps working after end-to-end encryption lands in M5. Retention and export of the audit log are not decided here and belong to M5.
