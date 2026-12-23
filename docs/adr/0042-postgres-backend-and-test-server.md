# 0042. Postgres backend and its test server

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0010](0010-coordinator-storage.md) gives the coordinator a Postgres backend beside SQLite and runs every storage test against both, with Postgres provided by `services-flake` inside `nix flake check`. [ADR 0035](0035-storage-trait-and-runtime-queries.md) fixes runtime queries, the shared conformance cases and byte order for listing users. [ADR 0038](0038-audit-log-schema-and-api.md) requires the database to refuse `UPDATE`, `DELETE` and `TRUNCATE` on audit rows, and [ADR 0039](0039-local-owner-bootstrap-and-sessions.md) asks Postgres to lock the bootstrap token row where SQLite uses `BEGIN IMMEDIATE`. None of them says how a sandboxed check reaches a server, how the Postgres cases stay out of a run that has none, which TLS features `sqlx` is built with, or what `sslmode` does.

`nix flake check` builds each check in a sandbox with no network. `services-flake` describes services as process-compose processes, which a developer usually starts with `nix run`. `process-compose-flake` turns each such configuration into a package, and a configuration with a process named `test` also becomes a check. That check is a `runCommand` that starts process-compose with its TUI off in the build directory, ends the run when `test` exits, and fails when `test` fails. The services start and stop inside the derivation, so the check needs no network and no service outside it.

Two other placements were weighed.

- **`postgresqlTestHook` in the nextest derivation.** nixpkgs starts a server in the check phase of a derivation through this hook. Its package marks `x86_64-darwin` and `aarch64-darwin` as bad platforms, so the `aarch64-darwin` job would lose the Postgres run, and the issue names `services-flake`.
- **A separate CI step.** A step could start the `services-flake` package on the runner and run `cargo nextest` beside it. The ruleset in `docs/github/ruleset-main.json` requires check names, so the step would either join an existing job and make its name cover more than `nix flake check`, or need a new required name. Local `nix flake check` would also stop covering Postgres.

`sqlx` 0.9.1 offers rustls with `ring` and webpki roots under `tls-rustls`, rustls with aws-lc-rs and webpki roots under `tls-rustls-aws-lc-rs`, and rustls with aws-lc-rs and the operating system trust store under `tls-rustls-aws-lc-rs-native-roots`. Its connector builds its own `ClientConfig` from `rustls::crypto::aws_lc_rs::default_provider()` and never reads the process default that `angelia_tls::install_crypto_provider` installs. The `webpki-roots` crate carries `CDLA-Permissive-2.0`, which `deny.toml` admits only for `webpki-root-certs`.

## Decision

**Check.** `nix/postgres.nix` defines one Postgres server through `services-flake` and two process-compose configurations around it. In `coordinator-postgres`, the `test` process waits until the server is healthy and runs `cargo-nextest nextest run` on an archive of the `angelia-coordinator` tests, which `nix/rust.nix` builds with `cargo nextest archive` from the shared dependency layer. The check has no Cargo and no vendored sources, and `cargo-nextest` runs an archive without Cargo. `process-compose-flake` exposes the configuration as `checks.<system>.coordinator-postgres`, so it runs inside `nix flake check` on every system CI builds. The workflow and the required check names stay as they are. `flake.nix` gains the `process-compose-flake` and `services-flake` inputs, which carry no inputs of their own.

**Server.** The server listens on a Unix socket under `./data/sock` and on no TCP port, so it collides with no other server and the sandbox needs no network. `initdb` runs with UTF-8 and the ICU root collation `und`, which orders case and accents unlike byte order, so the listing case fails on a schema that leaves out `COLLATE "C"`. A Postgres-only case checks that the default collation is not byte order, so the guard cannot quietly disappear. `pg_hba.conf` lets the `postgres` superuser in without a password and asks every other role for one with SCRAM, so a case can show that the coordinator sends the password from `database.passwordFile` and fails with a wrong one or none.

**Tests.** The Postgres module calls `storage_tests!` with `#[ignore]`, and the macro puts the attribute on every storage, audit and auth case. A default `cargo nextest run` and the `rust-nextest` check list them as skipped. The Postgres runs select them with `--run-ignored only` and the filter `test(/^storage::postgres::/)`. Each case connects as the superuser named by `ANGELIA_TEST_POSTGRES_URL`, creates a database named `angelia_test_` with a UUIDv7 in simple form, and drops it with `WITH (FORCE)` when the fixture drops.

**Local runs.** `just crates::test-postgres` runs the `coordinator-postgres-dev` configuration from `${XDG_RUNTIME_DIR:-/tmp}/angelia-postgres-<uid>`. Its process runs `cargo nextest run` from the working tree with the devShell's Cargo, and process-compose exits with the test run's status. The server's data stays in that directory between runs, and each case still gets a database of its own.

**Schema.** `migrations/postgres/` holds `0001` to `0003` under the same numbers as SQLite.

- **Ids.** User ids are `uuid`. Audit event ids are `bigint GENERATED ALWAYS AS IDENTITY`, which refuses an explicit id.
- **Times.** Every time is a `bigint` of whole microseconds since the Unix epoch, the integer SQLite stores, so both backends share the conversion helpers and their rounding.
- **Digests.** Token digests are `bytea` checked to 32 bytes.
- **Order.** `users.issuer` and `users.subject` use the `C` collation, so the unique index on the pair is in byte order and serves the listing.
- **Password hashes.** The check is `starts_with(password_hash, '$argon2id$')`, which compares bytes. The SQLite migration `0003` compares `substr(password_hash, 1, 10)` with `=` in place of `LIKE`, which ignores ASCII case, and a shared case refuses a hash that begins with `$ARGON2ID$` on both backends.
- **Audit guards.** Statement-level triggers refuse `UPDATE`, `DELETE` and `TRUNCATE` on `audit_events`. They fire even when a statement matches no row, and `INSERT ... ON CONFLICT DO UPDATE` fires the `UPDATE` trigger.
- **Encoding.** Opening the backend fails unless `server_encoding` is `UTF8`, since ADR 0035 compares text as UTF-8.

**Bootstrap.** `complete_bootstrap` locks the token row with `SELECT ... FOR UPDATE` before it checks for an owner. Under the default READ COMMITTED isolation, a second caller with the same token waits on the lock. Once the first commits, the second finds the row gone and the password row in place, and reports that the owner exists, as the shared concurrency case requires.

**Connection.** The coordinator connects only where `database.url` and the `*File` secrets say. Every public constructor of `PgConnectOptions` in `sqlx` 0.9.1, `from_url` included, starts from libpq's `PG*` environment variables and lets the URL override them. The backend therefore requires the URL to name a host or a socket directory, a user and a database, and it sets the port, `sslmode` and `application_name` from the URL or from libpq's defaults, with `angelia-coordinator` as the default application name. It always sets the password from the configuration, an empty one when none is configured, which `sqlx` also sends when a server asks and none is set, so `PGPASSWORD`, `PGPASSFILE` and `~/.pgpass` are never read. `PGHOSTADDR`, `PGSSLROOTCERT`, `PGSSLCERT`, `PGSSLKEY` and `PGOPTIONS` fill fields that no setter can clear, so the backend refuses to open while one of them is set, with an error that names the variable. Removing them from the process would need `std::env::remove_var`, which edition 2024 marks unsafe and which is sound only before any thread starts. A `sqlx` constructor without environment fallback would let the refusal go. The pool waits up to 30 seconds for its first connection and retries a refused one in that time, so a coordinator that starts beside its database waits for it. The `sqlx` migrator holds a Postgres advisory lock while it runs, so replicas that start together apply each migration once.

**TLS.** `sqlx` is built with `tls-rustls-aws-lc-rs-native-roots`. Its connector names aws-lc-rs itself, which is the provider of [ADR 0034](0034-rustls-crypto-provider.md), and it checks certificates against the operating system trust store through `rustls-native-certs`, as the OTLP exporter does through `rustls-platform-verifier`. `sqlx` has no way to take a provider or a `ClientConfig` from `angelia-tls`, so the connection reaches aws-lc-rs through the shared `rustls` build rather than through `install_crypto_provider`. `deny.toml` bans `ring`, so a change to `tls-rustls` or any other `ring` feature fails `cargo deny check`.

`sslmode` in the URL maps as follows in `sqlx` 0.9.1.

- **`disable` and `allow`.** No TLS. `sqlx` treats `allow` as `disable`.
- **`prefer`, the default.** TLS when the server offers it, plain text when it does not, and no certificate check.
- **`require`.** TLS or failure, with no certificate check.
- **`verify-ca`.** TLS with the chain checked against the system trust store and the file `sslrootcert` names, and no host name check.
- **`verify-full`.** As `verify-ca`, and the host name must match the certificate.

The example configuration and the NixOS option text recommend `verify-full` for a server reached over TCP. `sqlx` asks for TLS over a Unix socket in the same way, so a socket URL keeps the default `prefer` and falls back to plain text, since a local server rarely offers TLS there.

## Consequences

Every shared case runs against both backends in `nix flake check` on `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`, and a developer runs the same Postgres cases with one recipe. The check compiles the coordinator tests once more for the archive, on top of the cached dependency layer.

The Postgres cases pass in a plain `cargo nextest run` only as skipped tests, so a run without the recipe or the check says nothing about Postgres. A query added without a Postgres twin still fails the `coordinator-postgres` check, since every case runs there.

Concurrent appends can commit audit ids out of order, so the paging cursor that ADR 0038 leaves for later has to allow for an id that becomes visible after a larger one.

Postgres `text` cannot hold a NUL character while SQLite `TEXT` can, so a display name with one fails only on Postgres.

A deployment that sets one of the five refused `PG*` variables in the coordinator's environment fails at start until the variable is removed, and a URL that relied on `PGHOST`, `PGUSER` or `PGDATABASE` has to name the setting itself.

`opentelemetry_sdk` 0.33 depends on `rand` 0.9 while `sqlx-postgres` depends on `rand` 0.10, so `deny.toml` skips `rand` 0.9 and `rand_core` 0.9 under its multiple-versions ban until the SDK moves.
