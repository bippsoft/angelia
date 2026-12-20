# 0009. Readiness for a load-balanced coordinator

- Status: Accepted
- Date: 2026-12-19

## Context

Running several coordinator replicas behind a load balancer is a future goal. It is not built now, while three habits adopted now keep it cheap to add later. Without them, state accumulates in single processes and the eventual change becomes a rewrite.

## Decision

The coordinator follows three rules from its first commit.

1. No durable state lives only in one process. Tasks, sessions, approval rules and audit records are stored in the database from [ADR 0010](0010-coordinator-storage.md).
2. Live routing goes through an interface. A message for a daemon can arrive at a replica that does not hold that daemon's socket, so delivery is abstracted. The first implementation is in-process. Postgres `LISTEN/NOTIFY` or NATS implements it once more than one replica runs.
3. Daemon and client reconnects tolerate landing on a different replica. A reconnecting peer resumes from state held in the database and not from memory in the replica it left.

## Consequences

SQLite deployments are documented as single-replica, since SQLite does not support several writers across hosts. A reverse proxy in front of the coordinator can spread connections across replicas once these rules are in place, as [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) describes. Multi-replica operation itself is prepared in milestone 5.
