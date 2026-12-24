# 0038. Audit log schema and API

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-24, client addresses, the `client` actor and the login and credential events of ADR 0050

## Context

[ADR 0014](0014-observability-and-audit.md) makes the audit log a separate append-only table in the coordinator database, which the coordinator never updates or deletes from. Each row names the actor by the user id of [ADR 0035](0035-storage-trait-and-runtime-queries.md). Not every actor is a person. An approval rule of [ADR 0019](0019-agent-permissions-and-approval-rules.md) answers prompts on its own, and the coordinator acts for itself. A single nullable user id column would store all of those as NULL, and a reader could not tell a rule from the coordinator or from a reference that was lost.

The set of actions grows with later issues. Daemon enrollment and changes to roles and rules join approvals, signing and landings. SQLite cannot alter a `CHECK` constraint without rebuilding the table, and rebuilding an audit table means copying every row into a new one. The subjects of events also live in different places. An approval is an item in a thread on the daemon, identified within that thread, while signing requests and tasks have no tables yet.

The owner account and session storage of issue #23 are written in parallel and change `storage.rs`, `conformance.rs` and `sqlite.rs`, so the audit log should touch those files as little as it can.

## Decision

The audit log is the `AuditLog` trait in `storage/audit.rs`, and `Storage` requires it as a supertrait. The coordinator keeps one `Arc<dyn Storage>` and reaches the audit log through it. The trait appends an event and reads events back by time range, by subject or by actor. It has no operation that changes or removes an event. The SQLite implementation lives in `storage/sqlite/audit.rs` and the shared cases in `storage/audit/conformance.rs`. `storage_tests!` expands `audit_tests!`, so a backend that runs the storage cases runs the audit cases too.

An event has an id, the time it was recorded, an actor, an action and a subject.

- **Actor.** A kind and one column per kind of reference. A user actor fills `actor_user_id`. A rule actor fills `actor_rule_id` with the protocol's rule id and `actor_user_id` with the user the rule answers for, so the event still names that user after the rule is revoked. The coordinator fills neither. Table checks tie each column to its kind, so a NULL user id always means an actor that is not a user. `actor_user_id` references `users (id)` with no cascade, so a user who appears in the log can be neither deleted nor given a new id. `actor_rule_id` has no foreign key, since a revoked rule may leave its table while its events stay.
- **Action.** One of `approval_allowed`, `approval_rejected`, `signing_requested`, `signing_completed`, `signing_declined` and `landed`. A rule's automatic answer is an approval action whose actor is the rule.
- **Subject.** A kind and an id, plus the thread for an approval, whose item id is unique only within its thread. The kinds are `approval`, `signing_request` and `task`. The subject has no foreign key.
- **Closed sets.** Actions, subject kinds and actor kinds each live in a lookup table that the event columns reference. A later issue extends a set with an `INSERT` in a migration for each backend, and the Rust enum gains the variant. A shared case appends every action with every actor kind and subject kind, so a variant whose migration is missing fails it.
- **Time.** The backend stamps `recorded_at` from the coordinator's clock when it appends, in whole microseconds, so every backend stores the same value. SQLite stores an `INTEGER` of microseconds since the Unix epoch. A Postgres backend can store `timestamptz`, which keeps microseconds, as long as it passes the same cases. A time range includes its start and excludes its end, and a bound inside a microsecond rounds up.
- **Order.** The id is an integer the database assigns in append order, and every read returns events by id. A clock that steps back can give a later event an earlier time, and the id order still holds.
- **Client address.** `client_address` holds the address of the client a request came from, as [ADR 0043](0043-client-server-and-websocket-transport.md) resolves it through `trustedProxies`, in the text form of Rust's `IpAddr`. An IPv4-mapped IPv6 address is stored as its IPv4 address. `append_client_audit_event` fills it and `append_audit_event` leaves it NULL. The `client` actor kind stands for a caller that has not authenticated, which only this address names, and a table check requires the address for that kind.
- **No secrets.** No column holds a password, a session or bootstrap token, a challenge, a key, or a digest of any of them. An identifier the coordinator assigned or holds may appear, which covers user, daemon and join token ids and the credential id of a registered passkey. A credential id is public, since the browser sends it in the clear and it names no person. Text a client chose that the coordinator does not hold, such as the username of a failed login or an unknown credential id, never appears.

The database itself refuses to change an audit row. On SQLite, triggers abort every `UPDATE` and `DELETE` on `audit_events`. A third trigger aborts an insert whose id is already taken, since `INSERT OR REPLACE` removes the old row without firing delete triggers while recursive triggers are off. A Postgres backend must likewise reject `UPDATE`, `DELETE` and `TRUNCATE` in the database. The shared case runs raw statements through a test-only `RawStatement` trait that each backend implements. These guards stop application code. They do not stop a database role that may drop the triggers.

ADR 0014 also asks each row to name the tenant and the daemon. Neither has a table yet, so this schema leaves them out. Daemon enrollment adds a daemon column and its action, and tenants add theirs in M5. [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) added `daemon_id`, the `daemon` actor kind, the `daemon` and `join_token` subject kinds, and the enrollment, rotation and revocation actions. Migration `0007_login_audit.sql` added `client_address`, the `client` actor kind, the `tenant` and `passkey` subject kinds, and the login and credential actions of [ADR 0050](0050-passkeys-for-the-owner.md). A passkey subject stores its credential id in unpadded base64url, and a tenant subject stores the tenant id.

## Consequences

A new action costs one `INSERT` per backend and one enum variant, with no table rebuild. No read selects by client address yet, so the column has no index, and the reader of the audit log adds both when it needs them. A new actor kind that carries a reference adds a column and its check through `ALTER TABLE ADD COLUMN`. Reads return every matching event, which suits the first slice. A client that pages through a long log needs a limit and a cursor on the id, and retention and export stay with M5 as ADR 0014 says. The Postgres backend of issue #21 writes the same tables in its own dialect, implements `RawStatement` for its type, and passes the audit cases with no change to them.
