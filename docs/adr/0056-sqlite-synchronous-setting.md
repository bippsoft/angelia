# 0056. SQLite synchronous setting

- Status: Accepted
- Date: 2026-12-24
- Amended: 2026-12-24, the durable task writes under ADR 0054

## Context

[ADR 0035](0035-storage-trait-and-runtime-queries.md) opens the SQLite database in WAL mode with foreign keys on. `sqlx-sqlite` 0.9.1 sends no `synchronous` pragma unless asked, so every connection ran at SQLite's default of `FULL`, and every commit waited for an fsync of the write-ahead log. In the investigation for issue #101, a login's `INSERT INTO sessions` took 8.33 s while other jobs wrote to the same disk, and single writes took up to 12.5 s under disk load. Pull request #106 moved the state of the browser test coordinators to `/dev/shm`, which fixed the tests and left a production coordinator on a busy host stalling logins the same way.

In WAL mode two levels matter. Under `FULL` a commit returns once the log is synced to disk. Under `NORMAL` a commit returns once the log is written to the operating system, and the log is synced at each checkpoint. Both levels keep every commit through a crash of the coordinator process, since the operating system still holds what was written. On power loss or an OS crash, `NORMAL` can lose the commits made since the log was last synced. The frames of the log carry a running checksum, so recovery keeps the longest valid prefix and the database rolls back to an earlier consistent state without corruption. What is lost is always the newest commits, and a lost commit takes every later commit with it. SQLite puts no bound in time on that window. It closes at the next checkpoint, which runs automatically once the log passes 1000 pages, or at the next sync of the log for any other reason. A `FULL` commit on any connection syncs the whole log file, so it also makes every earlier commit durable.

The automatic checkpoint runs inside the statement whose commit crossed the threshold, so that one statement still waits for the disk. It syncs the log and the database file.

SQLite 3.54.1 refuses to change `synchronous` while a transaction is open, with the error `Safety level may not be changed inside a transaction`. On macOS, `fsync` does not flush the drive's cache, and SQLite asks for `F_FULLFSYNC` only while `PRAGMA fullfsync` is on, which it is not by default. `FULL` alone therefore does not survive power loss on macOS.

Some of the coordinator's writes hand another program something it keeps. Under [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) the daemon writes a rotated token over the one it held. If the coordinator loses the commit that stored the pending token, the daemon holds a token the coordinator does not know, every request answers `401`, and the daemon stays stopped until the owner revokes it and mints a new join token. Other writes withdraw a credential, and losing one quietly restores the credential.

## Decision

**Default.** Every connection in the SQLite pool runs at `synchronous = NORMAL`. The backend sets it through `SqliteConnectOptions::synchronous` beside `journal_mode(SqliteJournalMode::Wal)`, and `sqlx` sends both pragmas on every connection it opens. A test holds as many connections as the pool may open and reads `journal_mode` and `synchronous` back from each.

**Durable writes.** A write that must survive power loss or an OS crash runs on `SqliteStorage::durable_connection`. It takes a connection from the pool, marks it to close when it drops, and sets `synchronous = FULL` and `fullfsync = ON` before the caller begins its transaction. The `FULL` setting never returns to the pool, and the pool opens a fresh connection at `NORMAL` when it next needs one. Opening a connection costs a file open and the connect pragmas, which is small beside the sync the durable write waits for. `fullfsync` has no effect off macOS. A second test reads both pragmas from a durable connection, drops it, and reads `NORMAL` from every pooled connection.

A checkpoint after each such write was weighed. A checkpoint syncs the log only when it can copy frames into the database file, which a reader on an older snapshot can prevent, and when it does run it also writes and syncs the database file. Changing the pragma on a connection that leaves the pool is smaller and always syncs.

Five writes take the durable connection.

- **Enrollment.** `enroll_daemon` hands the daemon its first token, and the daemon stops reading its join token once it holds one.
- **Rotation.** `put_pending_daemon_token` stores the token the daemon writes over its old one.
- **Revocation.** `revoke_daemon` deletes a daemon's tokens.
- **Logout.** `delete_session` ends a session.
- **Passkey removal.** `remove_passkey` deletes a passkey the owner may have lost.

**Rule for later writes.** A write takes the durable connection when it withdraws a credential, or when its result leaves the coordinator as something another program keeps or acts on and repeating the request cannot repair its loss. Every other write runs at `NORMAL`.

**What `NORMAL` can lose.** On power loss or an OS crash, the newest commits of these tables can be lost.

- **Sessions.** A lost login leaves the client holding a token the restarted coordinator refuses, and the user logs in again. A lost deletion of expired sessions leaves rows that the session query already ignores, and the next login deletes them. Logout is durable.
- **Audit log.** Under ADR 0045 each event commits in the same transaction as the change it records, so a lost event takes its change with it and the log never names a change that did not survive. Events appended on their own, such as the approval and signing events of [ADR 0038](0038-audit-log-schema-and-api.md), can be lost from the end of the log. The events of the five durable writes survive, and so does every event committed before one of them. Loss removes only the newest rows, so the log stays append-only as [ADR 0014](0014-observability-and-audit.md) requires.
- **Join tokens.** A lost mint leaves the owner holding a token that enrollment refuses with `403 invalid_join_token`, and the owner mints another.
- **Daemon tokens.** Enrollment and a new pending token are durable. Moving the pending token to the current slot runs at `NORMAL`. A lost move restores the old current token beside the pending one, and the daemon's next use of the pending token moves it again. Until that use the old token works again, so a thief holding it gains the time between the coordinator's restart and the daemon's reconnect under [ADR 0047](0047-daemon-dial-out-and-reconnect.md). Revocation is durable.
- **Passkey sign counters.** A lost update leaves the stored counter at an earlier value. The authenticator's next count is still higher, so the owner's next login passes. A cloned authenticator that signs with a count inside the lost range also passes, once.
- **Passkey challenges.** A lost insert makes the finishing request fail, and the owner retries. A lost take restores the challenge for the rest of its five minutes, and the login it answered is lost with it, since that login committed later. The same signed assertion could then be replayed once. That needs an attacker who holds the assertion, which only the browser and the coordinator see, inside those five minutes.
- **Passkeys.** A lost registration leaves the passkey on the authenticator and unknown to the coordinator, so a login with it is refused as an unknown credential, as [ADR 0050](0050-passkeys-for-the-owner.md) describes for a removed passkey. The owner logs in with the password and registers it again. Removal is durable.
- **Owner and bootstrap token.** A lost bootstrap removes the owner and the password. The restart after the crash finds no owner and arms a new bootstrap token under [ADR 0039](0039-local-owner-bootstrap-and-sessions.md), and the owner sets the password again.
- **Tasks.** Issue #28 adds task state, and its writes follow the rule above, which [ADR 0054](0054-tasks-and-their-lifecycle.md) applies to each task write. A state change runs at `NORMAL` except a move to `landing` or `landed`, which the daemon and the remote act on. A lost one returns the task to its earlier state, so the coordinator has to be able to learn the current state again from the daemon, which is the source of truth for workspace state. A task write that the coordinator forwards to a daemon, such as creating the task, commits on the durable connection before it is forwarded, since the daemon acts on it and the coordinator would otherwise forget a task the daemon is running.

**Where state lives.** `stateDir` holds `coordinator.db` and its `-wal` and `-shm` files. It belongs on a persistent local filesystem of the coordinator's host whose fsync reaches the disk. A network filesystem does not work, since WAL mode needs shared memory between the connections of one host. A tmpfs such as `/dev/shm` empties on reboot and serves only the browser tests of #106. A disk shared with heavy writers such as builds or the Nix store still delays the five durable writes and the automatic checkpoints. In the OCI image of [ADR 0031](0031-coordinator-package-and-oci-image.md), `/var/lib/angelia-coordinator` is a named volume or a bind mount on such a disk. A deployment that cannot give the coordinator such a disk uses Postgres.

**Postgres.** The Postgres backend is unchanged. It sets no `synchronous_commit`, so every commit follows the server's setting, which defaults to `on` and waits for the server's log flush.

## Consequences

A login on a contended disk no longer waits for a sync of the log, except when its commit runs the automatic checkpoint. Moving checkpoints to a background task would remove that wait too, and is left until login times show it.

Enrollment, rotation, revocation, logout and passkey removal still wait for a sync and can take seconds on a contended disk. Each is rare, and a running daemon rotates once a day under ADR 0047. On macOS they wait for `F_FULLFSYNC`, which is slower than `fsync`. Each one closes a connection, so the next request that needs another opens one.

A power loss or OS crash can undo the newest logins, passkey uses, registrations, standalone audit events and task state changes. None of these leaves a daemon or the owner holding a credential the coordinator refuses without a way back, and none restores a withdrawn credential. A new write that does either has to take the durable connection, and its review checks that.
