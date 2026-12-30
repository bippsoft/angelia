# 0093. The Daemons section of Settings

- Status: Accepted
- Date: 2026-12-30

## Context

Issue #203 gives the owner a way to enroll and revoke daemons from the web client. [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) serves `POST /api/v1/daemons/join-tokens`, `GET /api/v1/daemons` and `POST /api/v1/daemons/{id}/revoke` to a session that holds `Permission::ManageDaemons`, and until now only the NixOS VM test called them. Enrolling a daemon by hand needed curl.

Four facts shape the section.

- **No mockup draws it.** [ADR 0060](0060-client-settings.md) takes its sections from the eight Settings mockups, and none of them shows daemons. The rows the mockups draw for records and status, such as the harnesses, are drawn as lists with a state beside each name.
- **The listing has no connection state.** `GET /api/v1/daemons` returns each daemon's id, tenant, name, enrolling user and times. Whether a daemon is connected lives in the registry of [ADR 0047](0047-daemon-dial-out-and-reconnect.md), which `DaemonConnections::is_connected` reads. The new task flow of [ADR 0068](0068-task-creation-flow.md) learns it by sending `repository/list` to each daemon and reading `-32001`, which costs one routed request per daemon.
- **Every session is the owner until M2.** `authorize` grants every permission under [ADR 0011](0011-identity-and-authentication.md), and `AccountSession` carries no role. The coordinator already answers `403 forbidden` to a session without the permission, so that answer is the one signal a client can trust.
- **`angelia-daemon run` takes the join token from a file.** The file path and the state directory must be absolute, and with neither a systemd credential nor `STATE_DIRECTORY` the state directory defaults to `/var/lib/angelia-daemon`.

## Decision

**Listing.** Each daemon of `GET /api/v1/daemons` gains `connected`, a boolean that says whether the daemon holds a connection to the replica that answered. A revoked daemon reports `false`, since revocation closes its connections. The router of [ADR 0051](0051-routing-between-clients-and-daemons.md) reaches a daemon from the same registry, so `connected` matches what a routed request finds on that replica. Delivery across replicas waits for M5, as ADR 0054 records for `task/changed`, and `connected` follows it then. `DaemonInfo` in `@angelia/client` carries the member, and the client asks no daemon for its state.

**Section.** Settings gains Daemons at `/settings/daemons`, after Models and agents. It holds two panels.

- **Enroll a daemon.** A button mints a join token. The page shows the token with a copy button, the time it expires, and the commands that enroll a host with it. The token stays in the page's memory alone and is dropped by Done, by leaving the page and by a reload, since the coordinator keeps only its digest. An optional name of the host goes into the commands as `--name`.
- **Enrolled daemons.** Each daemon is listed by its name, or by its id when it has none, with Connected, Not connected, or Revoked and its time. With details on, the row adds the id and the enrollment time. The list is read when the section opens, after a mint, every 5 seconds while the section is open, and on List again. Connections are not pushed to clients, and a host that runs the commands then shows as Connected within 5 seconds.

**Commands.** `daemonInvocation` in `@angelia/client` builds two lines to run in an empty directory of the host.

1. `(umask 077 && printf '%s\n' TOKEN > join-token)` writes the token to a file that only its owner reads.
2. `angelia-daemon run --coordinator=URL --join-token-file="$PWD/join-token" --state-dir="$PWD/angelia-daemon"` enrolls and stays connected, and `--name=NAME` follows when a name was given.

`$PWD` gives the daemon the absolute paths it requires and keeps the daemon token beside the token file, so the commands work without root and without systemd. The web client takes `URL` from the page's origin. The desktop app keeps the coordinator address on the Rust side under ADR 0053, so `Platform` gains an optional `coordinatorUrl`, which the desktop leaves unset, and the commands then name `COORDINATOR_URL` with a hint to replace it. The section adds that a host with the Angelia module sets `joinTokenFile` instead, as ADR 0045 configures it.

**Revocation.** Revoke opens a confirmation in the row that says the daemon's connections close, its token ends and the host needs a new join token. Only Revoke daemon in that confirmation calls `POST /api/v1/daemons/{id}/revoke`, and Cancel sends nothing. A revoked daemon keeps its row with no Revoke button, as ADR 0045 keeps the record.

**Who sees it.** The Settings list shows Daemons once `GET /api/v1/daemons` has answered, and hides it while the first listing runs and after a `403`. Opening `/settings/daemons` after a `403` returns to `/settings`. Any other failure shows the entry and the error in the section, so an unreachable coordinator does not hide what the owner may use. Until M2 every session lists daemons, so every user sees the section, and once RBAC fills `authorize` the same answer hides it from users without `Permission::ManageDaemons`.

**Verification.** `crates/angelia-coordinator/tests/daemon.rs` checks `connected` before and after a daemon connects and after it is revoked. `packages/client/src/daemons.test.ts` checks the commands, their quoting and the token file's mode, and the endpoint calls. `apps/web/e2e/daemons.spec.ts` mints a token in the page, runs the shown commands with the real `angelia-daemon`, waits for Connected, cancels one revoke and confirms a second, and sees the daemon stop with status 2. A second spec answers the listing with `403` and finds no Daemons entry or section.

## Consequences

The owner enrolls a host by copying two lines from the browser, and the join token never leaves the page except through the copy. A join token that the owner dismisses before use stays valid until it expires within the hour, as any minted token does under ADR 0045.

`GET /api/v1/daemons` gains a member, which older clients ignore under ADR 0008. The answer depends on the replica that serves it, which is the same limit that routing has until M5.

The section polls every 5 seconds while it is open. With one owner and a handful of daemons that is one small query per interval, and a push of connection changes can replace it when a fleet view needs one in M2.

The commands keep the daemon token in the directory they run in. A host meant to run the daemon for long should use the modules of ADR 0045, which keep the token in the service's state directory and restart the daemon.
