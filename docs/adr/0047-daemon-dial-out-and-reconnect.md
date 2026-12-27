# 0047. Daemon dial-out and reconnect

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-23, the registry holds each daemon's tenant and unanswered requests under ADR 0051
- Amended: 2026-12-27, state writes and their fsyncs run off the runtime thread under issue #136

## Context

[ADR 0008](0008-wire-protocol.md) has the daemon dial out to the coordinator, so a development host opens no inbound port. [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) gave the coordinator the daemon WebSocket on `GET /api/v1/daemon` and gave the daemon `angelia-daemon enroll`, which enrolls or rotates its token, connects once and exits. It left three things to issue #29. The daemon has to stay connected and come back after a lost connection. Its token never expires, so it needs a rotation policy that does not depend on restarts. The modules have to run the long-lived daemon in place of the one-shot command.

[ADR 0009](0009-load-balancing-readiness.md) requires a reconnecting daemon to tolerate a different coordinator replica, and it requires live routing to go through an interface. Issue #27 routes envelopes between clients and daemons next, and it needs a place on the coordinator that finds a daemon's open connection. A daemon that loses its network without a TCP reset can leave a dead connection on the coordinator for hours, and the same daemon can reconnect before the coordinator notices.

[ADR 0012](0012-secrets-through-nix.md) has every secret arrive through a `*File` path or `$CREDENTIALS_DIRECTORY`, and outside systemd through an environment variable holding a path.

## Decision

**Command.** `angelia-daemon run` takes the options of `angelia-daemon enroll` and does not exit on its own. Without a token in the state directory it enrolls with the join token. With one it rotates the token before its first connection. It then keeps one WebSocket open to the coordinator. The daemon binds no socket, so it listens on no port. `angelia-daemon enroll` stays as the one-shot check for an operator.

**Configuration.** `--coordinator` can also come from `ANGELIA_DAEMON_COORDINATOR_URL`, and `--join-token-file` from `ANGELIA_DAEMON_JOIN_TOKEN_FILE`, so launchd and a shell configure the daemon the way systemd does. The systemd credential `joinToken` still wins over the file. The join token is the daemon's only secret input, and the daemon token it is exchanged for lives in the state directory of ADR 0045.

**Reconnect.** After a lost connection or a failed attempt the daemon waits and dials again. The delays double from 1 second to a cap of 60 seconds, and each delay is drawn at random between half of its ceiling and the whole of it. That equal jitter spreads the daemons a stopped replica drops, and the lower bound keeps a daemon from dialing again at once. A connection that lasted 60 seconds starts the delays over. Each attempt opens a new TCP connection and resolves the host again, so a load balancer or a changed DNS answer can send it to another replica. The daemon carries nothing from one connection to the next except its token, and every replica checks the token against the shared database, so the replica it reaches needs no memory of the one it left. Enrollment at the first start retries the same way while the coordinator cannot be reached.

**Liveness.** The daemon sends a WebSocket ping every 20 seconds and drops a connection that has sent it nothing for 60 seconds, which catches a path that died without a reset. The coordinator drops a daemon connection that has sent nothing for 60 seconds, and the daemon's pings keep a healthy one open.

**Close codes.** Code 4003 means the owner revoked the daemon, so the daemon exits with status 2 as for any refused token. A refused upgrade or rotation with 401 does the same. Code 1001 from a stopping coordinator and every other close or failure lead to a reconnect. A failure on the host, such as an unwritable state directory or a missing join token, exits with status 1. On SIGTERM or SIGINT the daemon closes its connection with 1001 and exits with status 0.

**Rotation.** Beyond the rotation at each start, the daemon asks `POST /api/v1/daemon/token` for a new token every 24 hours while it runs, without dropping its connection. ADR 0045 promotes a pending token the first time the daemon presents it. A daemon that stays connected presents it on its next reconnect or its next rotation, so an old token stops working at most one interval after it was replaced. A rotation that fails for a transient reason is tried again 10 minutes later.

**Writes off the runtime thread.** The daemon runs every task on one current-thread runtime, so a call that blocks on the disk stops its pings, its reads and every answer in flight. Issue #135 measured a stall of about 200 ms while a rotation wrote its token. Every write to the state directory replaces its file through a rename and syncs the file and the directory. That covers the token, `enrollment.json`, `repositories.json`, `workspaces.json`, `envrc-approvals.json` and each entry under `environments/`. `enroll::off_runtime` runs that work on a blocking thread through `spawn_blocking` while the connection and the other answers go on. The repository registry and the `.envrc` approvals hold a lock across each write, so one change cannot replace the file another just wrote, and readers see the old list until the write returns. A rotation hands its new token to the dial loop only after the write has returned, so the daemon presents a token only once it is on disk, and a crash at any point leaves a token the coordinator accepts. A write on the blocking thread goes on to the end even if the daemon stops waiting for it. A rotation still in flight when its connection ends therefore stays with the dial loop, which finishes it before it dials again. Otherwise the daemon could keep its old token in memory while a newer one reached the disk, and a later rotation would replace the pending token that the disk then holds.

**Connection registry.** `server::connections::DaemonConnections` holds the daemon connections of one replica, one per daemon, and `Server::daemon_connections` exposes it. A connection registers when its upgrade completes and leaves when it ends. A newer connection of the same daemon replaces the older one, which closes with code 4004, so a daemon that reconnects before the coordinator noticed its dead connection is reachable at once. `send` queues a text message for a daemon's connection to write, and it waits while the queue of 64 messages is full. `is_connected` and `connected` report what the replica holds. Each entry also holds the daemon's tenant and the client requests the connection carried and the daemon has not answered, and the router of [ADR 0051](0051-routing-between-clients-and-daemons.md) delivers through it. This is the in-process delivery of ADR 0009, and a delivery across replicas over Postgres `LISTEN/NOTIFY` or NATS can stand behind the same three methods in M5.

**Modules.** With `coordinatorUrl` set, the NixOS unit and the Home Manager user unit run `angelia-daemon run` with the arguments they gave `enroll`, under `Restart=on-failure` and `RestartPreventExitStatus=2`. The launchd agents of nix-darwin and Home Manager run the script `angelia-daemon-run`, which replaces `angelia-daemon-enroll` and turns status 2 into status 0 as ADR 0045 describes.

## Consequences

A daemon stays reachable across coordinator restarts and network failures without the service manager restarting it, and the VM test of [ADR 0036](0036-nixos-modules.md) shows one process reconnecting after the coordinator restarts. A revocation stops the unit at once, since the open connection carries code 4003.

A stolen daemon token now works for at most about two rotation intervals while the real daemon runs, and not until the daemon next restarts. Each rotation writes a `daemon_token_rotated` audit event, which is one event a day for each running daemon.

Two daemon processes that share one state directory replace each other's connection in turn. Each sees code 4004 and reconnects after its backoff, so the fight is slow and visible in both logs.

A slow disk delays the rotation it writes for and nothing else on the connection. A connection lost during a rotation dials again only once that rotation has finished. That wait lasts as long as the rotation request, which times out after 30 seconds, and then its write.

A daemon that pings less often than every 60 seconds loses its connection on the coordinator. Every daemon build pings every 20 seconds, so this binds only other clients of the daemon endpoint.

A daemon connection to one replica is not in the registry of another. Until M5 adds delivery across replicas, a deployment runs one replica, as ADR 0009 already says for SQLite.
