# 0039. Local owner bootstrap, passwords and sessions

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-26, the logout event in the transaction of the session deletion

## Context

[ADR 0011](0011-identity-and-authentication.md) gives the first slice one local owner account. The coordinator prints a bootstrap token at first start, the owner uses it once to set a password, and the token is then invalid. [ADR 0035](0035-storage-trait-and-runtime-queries.md) names the local issuer `local` and keys other tables by the user's surrogate id. [ADR 0033](0033-coordinator-configuration.md) already reads the `bootstrapToken` secret from its credential or from `bootstrapTokenFile`.

None of them says what the token looks like, how it is stored, how long it lives, or what counts as the owner existing. They also leave open which parameters hash the password, how the owner sets a password before the coordinator serves any client, and what a login returns. The WebSocket server of issue #25 depends on this work, and it needs one function that turns a presented credential into a user.

## Decision

**Owner.** The owner is a user under the `local` issuer, with the subject `owner` unless the bootstrap names another. Its password hash lives in a separate `local_passwords` table keyed by the user id, so the `users` table keeps the shape OIDC users share. The owner exists once any row of `local_passwords` exists.

**Bootstrap token.** Each start that finds no owner arms a token valid for one hour and replaces any earlier one, so the token from the latest start is the one that works. With `bootstrapTokenFile` or the `bootstrapToken` credential set, that value is the token. It must be at least 32 bytes long, and the log names only where it came from. Without one, the coordinator generates `agb_` followed by 32 bytes from the system random number generator in unpadded base64url. It logs that token once, at `warn` level, in the `bootstrap_token` field. Storage keeps only the token's SHA-256 digest, in a table that holds at most one row. A start that finds an owner arms nothing and ignores a configured token.

The bootstrap checks in one transaction that no owner exists and that the presented digest matches an unexpired token. It then deletes the token, creates the user and stores the password hash. A second use finds the owner and is refused. A wrong or expired token is refused. A wrong one stays pending, and the next start replaces an expired one. SQLite takes the write lock with `BEGIN IMMEDIATE` before the first read, so two concurrent uses of one token complete once. A Postgres backend gets the same result by locking the token row with `SELECT ... FOR UPDATE`.

Tokens are hashed with SHA-256 and not with Argon2id because a token carries 256 random bits. A slow hash adds nothing at that entropy, and the 32-byte floor on a configured token keeps a chosen token near it.

**Setting the password.** `Accounts::bootstrap_owner` in `angelia_coordinator::auth` is the operation the client server calls. Until that server exists, the same operation runs as a subcommand:

```
angelia-coordinator [--config PATH] owner bootstrap --password-file PATH
    [--token-file PATH] [--username NAME] [--display-name NAME]
```

A path of `-` reads one line of standard input. When both are `-`, the token is the first line and the password the second. Without `--token-file`, the configured token is used. Each file goes through the secret loader of [ADR 0012](0012-secrets-through-nix.md), so an error names the option and never the contents. The token is checked before the password is hashed, so a wrong or expired token costs no Argon2id run.

The NixOS module installs `angelia-coordinator-owner-bootstrap`, which runs the subcommand through `systemd-run` as the unit's dynamic user, with the unit's state directory and credentials. Run directly as root, the subcommand would leave root-owned files in a state directory that belongs to the dynamic user. The transient unit cannot read files owned by root, so secrets reach it on standard input or through the credential.

**Passwords.** A password is hashed with Argon2id, version 0x13, using 64 MiB of memory, 3 passes, 4 lanes, a 16-byte salt and a 32-byte tag. This is the second recommended option of RFC 9106, section 4, meant for hosts that cannot spend the 2 GiB of the first. The `argon2` crate defaults to 19 MiB, 2 passes and 1 lane, which is the floor the OWASP password storage guidance sets. Only the owner logs in today, and the coordinator runs on a server, so the larger RFC option costs little. One hash takes about 70 ms on an Apple M6 and runs on a blocking thread, off the async workers.

The hash is stored as a PHC string, which names its own parameters, so raising them later leaves existing hashes verifiable. The verifier takes the algorithm from the string, so the schema accepts only strings that begin with `$argon2id$`. A password must be at least 15 characters long, the length NIST SP 800-63B revision 4 requires of a password that is the only factor, and at most 1024 bytes. A login that names no user verifies a decoy hash, so it takes as long as a wrong password and does not reveal which usernames exist.

**Sessions.** `Accounts::login` verifies the password and issues a session token of `ags_` followed by 32 random bytes in unpadded base64url. Storage keeps the token's SHA-256 digest, the user id, the creation time and the expiry. A session lasts seven days from login and is not extended by use. A session can drive agents that run commands on development hosts, but it cannot land a change, since landing requires the user's own signature. Seven days bounds a stolen token while asking the owner to log in about once a week.

Expiry is enforced in the storage query, which finds a session only while its expiry is later than the time the caller passes. That time comes from the coordinator's clock and not from the database, so a Postgres server with a skewed clock decides nothing and tests control time. Each login deletes expired rows. `Accounts::session` returns the user and the expiry for a presented token, and it returns nothing for a token of the wrong shape without a query. `Accounts::logout` deletes one session. When the session was valid, `AuthStorage::delete_session` appends its `logged_out` event in the same transaction, so a failed append rolls the deletion back and the session stays valid.

**Storage.** The new operations form the `AuthStorage` trait in `storage::auth`. `Storage` requires it as a supertrait beside the `AuditLog` of [ADR 0038](0038-audit-log-schema-and-api.md), so `Arc<dyn Storage>` reaches users, the audit log and accounts, while the methods of `Storage` itself stay unchanged. The shared cases live in `storage::conformance::auth`, and `storage_tests!` expands them for every backend. Digests are a `TokenHash`. The SQLite tables come from `0003_local_accounts.sql`, after the audit log's `0002_audit.sql`. A Postgres backend stores digests as `bytea`.

**Time.** Times follow the convention of ADR 0038. The trait takes and returns `SystemTime`, and SQLite stores an `INTEGER` of whole microseconds since the Unix epoch in UTC. A Postgres backend may use `timestamptz` as ADR 0038 allows. The conversions are the audit log's own helpers, so the two modules round the same way. A time inside a microsecond rounds up, which means a session or a bootstrap token is treated as expired up to a microsecond early and never late. `storage::stored_time` applies that rounding, and `Accounts` applies it to the current time before deriving an expiry, so an expiry it returns equals the one storage reads back.

## Consequences

A generated token stays in the journal after it has been used or has expired, which ADR 0011 accepts for this one secret. A configured token is re-armed by every start while no owner exists, so its lifetime is in the hands of whoever controls the file and the restarts. Replacing the file rotates it.

A login holds 64 MiB for about 70 ms. The server in issue #25 has to bound concurrent logins and rate-limit failed ones, or a flood of logins exhausts memory. A WebSocket connection outlives its session unless the server closes it, so the server closes each connection at the expiry `Accounts::session` returns.

Passwords are hashed as the bytes the client sends, without Unicode normalization. Two clients that encode the same accented password differently do not match. The web client should normalize before sending, or a later change normalizes on the coordinator.

Development builds compile `argon2` and `blake2` with optimizations through profile overrides in `Cargo.toml`. Without them one hash takes about 0.9 s in a debug test run, against 70 ms with them.

The first slice has no password change, no session listing and no way to reset a lost owner password short of removing the database. Each of these is a later change on the same tables.
