# 0035. Storage trait and runtime queries

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-23, the Postgres backend landed under ADR 0042
- Amended: 2026-12-24, SQLite connections run at `synchronous = NORMAL` under ADR 0056

## Context

[ADR 0010](0010-coordinator-storage.md) puts coordinator storage behind a trait with a SQLite and a Postgres backend, each with its own migration directory, and requires every storage test to run against both. It does not say how queries are checked, how the coordinator holds a backend chosen at start, how other tables refer to a user beyond the `(issuer, subject)` pair from [ADR 0011](0011-identity-and-authentication.md), or which string the local issuer is.

`sqlx` offers compile-time checked query macros. Each macro connects to the database named by `DATABASE_URL` while the crate compiles, or reads offline data that `cargo sqlx prepare` wrote earlier. A Nix sandbox build has no network and no database, so the macros would need offline data committed to the repository. The macros also infer the backend from that one URL, so a crate whose queries target SQLite and Postgres would need two sets of offline data kept in step.

## Decision

Queries are built at run time with `sqlx::query`, `sqlx::query_as` and `sqlx::query_scalar`, and `sqlx` is built without the `any` and `json` features. Nothing in the build reads `DATABASE_URL`, so `nix flake check` compiles the coordinator in the sandbox with no database and no offline data. The shared storage tests stand in for compile-time checking. Each backend runs every case against a fresh database, so every query runs in CI against the dialect it was written for.

Migrations are embedded with `sqlx::migrate!`, which reads the migration directory while the crate compiles and needs no database. A build script reruns the build when a file under `migrations/` changes, and `nix/rust.nix` adds the `.sql` files to the source crane builds from. Migration files are named `NNNN_description.sql`, and the same number names the same change in `migrations/sqlite/` and `migrations/postgres/`.

The trait is `Storage`, made dyn-compatible with `async-trait`, so the coordinator opens the backend the configuration names and holds it as `Arc<dyn Storage>`. The shared tests live in `storage::conformance`. A backend's test module implements the `Fixture` trait for a fresh database that it removes on drop and can open more than once, then passes a function returning one to the `storage_tests!` macro. The macro expands to one test per case. Most cases take the opened backend as `&dyn Storage`, and cases that reopen the database take the fixture.

Each user has a surrogate id that the coordinator generates when it creates the user, a UUIDv7, so ids sort by creation time. Other tables, the audit log of [ADR 0014](0014-observability-and-audit.md) included, refer to a user by this id. A user can later link a second identity provider, and a reference that named the pair would then point at only one of that user's identities. The `(issuer, subject)` pair stays as a `UNIQUE` constraint, so one identity belongs to at most one user, and a check constraint rejects an empty issuer or subject in each backend. Postgres stores the id as `uuid`. SQLite stores it as `TEXT` in the hyphenated form, so the same value reads the same in both, and the backend binds it as `uuid::fmt::Hyphenated` because `sqlx` encodes a plain `Uuid` as a BLOB on SQLite, which a `STRICT` `TEXT` column rejects. The local issuer is the string `local`. OpenID Connect requires an issuer to be an `https` URL, so `local` cannot collide with one.

Listing users orders them by issuer and then subject, each compared byte by byte as UTF-8. SQLite's default `BINARY` collation already does this. A Postgres backend has to request the `C` collation, since the database default is often a locale collation that orders case and accents differently, and a conformance case checks the order.

The SQLite backend links the SQLite that `libsqlite3-sys` bundles, version 3.54.1 at the time of writing, so neither the build nor the host needs a system SQLite. It opens the database in WAL mode with foreign keys on, at `synchronous = NORMAL` with a few writes at `FULL` as [ADR 0056](0056-sqlite-synchronous-setting.md) sets out, creates tables as `STRICT`, and creates a missing state directory with mode `0700`. The `users` table is also `WITHOUT ROWID`, which SQLite recommends for a non-integer primary key and rows under about 200 bytes on a 4 KiB page. That keeps the table to one b-tree keyed by the id beside the index on the identity, where a rowid table would add a third.

## Consequences

A query with a typo or a wrong column type compiles, and fails only when the shared tests run it, so every query needs a conformance case that runs it. In exchange no offline query data lives in the repository and the build needs no database.

`sqlx-core` 0.9 pins `base64` 0.22 and, through `hashlink`, `hashbrown` 0.16, while other dependencies use `base64` 0.23 and `hashbrown` 0.17. `deny.toml` skips the older two under its multiple-versions ban until `sqlx` moves.

A configuration that sets `database.url` opens the Postgres backend of [ADR 0042](0042-postgres-backend-and-test-server.md), whose users table puts the `C` collation on `issuer` and `subject`.
