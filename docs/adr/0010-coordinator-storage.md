# 0010. Coordinator storage on SQLite or Postgres

- Status: Accepted
- Date: 2026-12-19

## Context

Self-hosting is simplest when the coordinator stores everything in one SQLite file. Multi-tenant deployments and several replicas need Postgres. Both kinds of deployment exist from the first release, so both backends are supported from the start.

## Decision

The coordinator uses `sqlx` behind a storage trait, with two backends.

- When `database.url` is unset, the coordinator uses SQLite at `${stateDir}/coordinator.db`.
- When `database.url` points at Postgres, the coordinator uses Postgres. The NixOS module sets it when a Postgres service is configured, and its password comes from `database.passwordFile` as [ADR 0012](0012-secrets-through-nix.md) requires.

Queries stay plain SQL. Migrations live in one directory per backend, so each migration is written twice and the dialect differences stay visible. Every storage test runs against both backends in CI, with Postgres provided by `services-flake` inside `nix flake check`.

## Consequences

Each schema change costs two migrations and both sets of tests. In exchange the queries stay readable and no ORM hides the dialects. Users are keyed by `(issuer, subject)` from the first migration, so OIDC in milestone 2 needs no data migration. SQLite deployments run as a single replica, as [ADR 0009](0009-load-balancing-readiness.md) states.
