# 0051. Routing between clients and daemons

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-24, the daemon answers the repository methods under ADR 0055 and the workspace methods under ADR 0057
- Amended: 2026-12-26, the daemon answers `workspace/diff` under ADR 0063
- Amended: 2026-12-26, the daemon answers the environment methods under ADR 0061
- Amended: 2026-12-28, the daemon hosts sessions and receives answers to its requests under ADR 0070
- Amended: 2026-12-28, `signing/request` reaches native clients alone and `signing/report` reaches the coordinator under ADR 0072
- Amended: 2026-12-29, the daemon acts on the first answer with a result to an approval or a question under ADR 0089

## Context

[ADR 0008](0008-wire-protocol.md) carries every message in an envelope whose `routing` object names the tenant, the daemon, the thread and the kind, and it left a correlation member for replies to be added before M5. [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) requires the coordinator to route, audit and enforce permissions from that metadata alone, since M5 encrypts the payload. [ADR 0009](0009-load-balancing-readiness.md) puts live routing behind an interface whose first implementation is in-process. [ADR 0043](0043-client-server-and-websocket-transport.md) answered every daemon method with method not found and noted that pushing daemon messages to a client needs an outgoing queue per connection. [ADR 0047](0047-daemon-dial-out-and-reconnect.md) built `DaemonConnections`, which holds one connection per daemon on each replica.

Issue #27 routes envelopes between the two kinds of connection. Its criteria are that routing reads only envelope metadata, that the interface admits a router across replicas later, and that a daemon reconnect resumes routing without client action. Before M5 the only plaintext that names the requesting client is the JSON-RPC id inside the payload, so routing answers by that id would break the first criterion.

## Decision

**Direction.** `angelia_protocol::method::direction` returns the direction of a method name from the bindings in `method.rs`, and a test checks it against the method table. The coordinator decides where a message goes from the direction of `routing.kind` and the side that sent it.

| From | Kind | Goes to |
| --- | --- | --- |
| client | `client_to_daemon` | the daemon `routing.daemon` names, as a request |
| client | `daemon_to_client` | the daemon `routing.daemon` names, as an answer to its request |
| daemon | `daemon_to_client` | the client `routing.client` names, or every client of the tenant |
| daemon | `client_to_daemon` | the client `routing.client` names, as an answer to its request |

A kind with the direction `client_to_coordinator` is answered by the coordinator as before, and an unknown kind from a client is answered with method not found. A `signing/request` from a daemon goes to the native clients of the tenant alone, an answer to it passes the checks of [ADR 0072](0072-bound-signing-requests.md) first, and `signing/report` goes to the coordinator, as that record describes. The coordinator never decodes the payload of a routed message. The receiver checks that the payload method equals the kind, as ADR 0008 already requires of every receiver.

**Correlation.** `Routing` gains two optional members. `client` is a `ClientId`, which the coordinator generates for each client connection as a UUID v7. It writes the member on every message it passes from a client to a daemon, overwriting whatever the client sent, so no client can answer for another. `request` is the JSON-RPC id of the request a message is or answers. A client sets it on each request for a daemon, and the TypeScript client in `packages/client` does so. A daemon keeps the routing of a request on its answer. These members are the correlation member ADR 0008 asked for, and ADR 0008 is amended to name them.

**Interface.** `server::router::Router` has two methods. `to_daemon` delivers an envelope to the daemon its routing names within its tenant, waiting while the daemon's queue of 64 is full. `to_clients` delivers to the client `routing.client` names in the tenant, or to every client of the tenant when it names none, and it never waits. `InProcess` implements both over `DaemonConnections` and the new `ClientConnections` of one replica, and `Server` holds it as `Arc<dyn Router>`.

**Client queues.** Each client connection registers in `ClientConnections` with a queue of 256 messages. A client whose queue is full leaves the registry, and its connection closes with code 4005, so a slow client never holds up a daemon. The web client reconnects and replays its subscriptions under [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md), which reads the thread again.

**Checks.** Every routed message from a client must name the session's tenant and a daemon, and the session must hold `Permission::UseDaemons`, which every session holds until M2. The daemon must be registered on the replica in the same tenant. Every message from a daemon must name the daemon's own tenant, and it may name only its own id as `routing.daemon`, which the coordinator then fills in. An answer from a daemon must name a client. The coordinator drops a daemon message that breaks a rule and logs it. A refused request from a client is answered with an error whose id is `routing.request`. A broken tenant, permission or missing daemon is invalid request -32600, and any other failure to deliver is the new `error_code::DAEMON_UNAVAILABLE`, -32001. An answer from a client to a daemon's request gets no answer when it is refused, as JSON-RPC answers no response.

**Unavailable daemons.** The coordinator answers -32001 in two cases. In the first, no connection of the daemon is registered in the client's tenant on the replica the client reached. That covers an unknown id, a daemon of another tenant, a daemon that is offline and a daemon connected to another replica, and the one answer tells a client nothing about daemons outside its tenant. In the second, the daemon's connection ended before the daemon answered. Each daemon connection keeps the requests it carried under their client and `routing.request` until the daemon answers them. When the connection ends, including when a newer connection replaces it with 4004, the coordinator answers each remaining request with -32001 under the routing it arrived with.

**Reconnect.** Nothing a client holds refers to a daemon connection. Once a daemon reconnects, its next request reaches the new connection, and requests in flight at the loss have already been answered with -32001, so the client retries them.

**Daemon.** `angelia-daemon` answers each routed request under the routing of the request, so the answer returns to the client that asked. It handles the repository methods of [ADR 0055](0055-repository-registration-and-version-control-detection.md), the workspace methods of [ADR 0057](0057-task-workspaces.md), `workspace/diff` of [ADR 0063](0063-workspace-diffs.md), the environment methods of [ADR 0061](0061-envrc-approval-and-loading.md), the session methods of [ADR 0070](0070-claude-code-sessions.md) and `landing/start` of [ADR 0072](0072-bound-signing-requests.md), and it answers every other request with method not found. A request whose payload method differs from its kind is an invalid request. Notifications and responses get no answer, and a response is handed to the daemon's request it answers, which is a `signing/request` of ADR 0072 or a request of a session. The NixOS VM test of [ADR 0036](0036-nixos-modules.md) sends `thread/read` through the coordinator and reads the daemon's empty thread, and after the revocation it reads -32001 for the same request.

**Across replicas.** Delivery across replicas is out of scope. A client on one replica gets -32001 for a daemon connected to another, and a deployment runs one replica until M5, as ADR 0047 says. A router across replicas implements the same two methods and publishes what the local registries do not hold over Postgres `LISTEN/NOTIFY` or NATS. The requests a daemon connection carried stay with the replica that holds its socket, since that replica sees the connection end.

## Consequences

Routing, the checks and the answers for an unreachable daemon read only `routing`, so encrypting the payload in M5 changes nothing in the router. A client that leaves out `routing.request` is still routed, while an answer the coordinator writes for its request then carries a `null` id that the client cannot match, and the client's own timeout ends the request.

Every client of a tenant receives every notification of every daemon in it until thread subscriptions narrow delivery. In M1 the tenant has one owner, so that is the owner's own clients. A daemon request sent to several clients can be answered several times, and the daemon acts on the first, as ADR 0008 describes.

**Amendment under ADR 0089.** For `approval/request` and `ask/request` the daemon acts on the first answer with a result, and an error answer from a client leaves the request waiting, under [ADR 0089](0089-delivery-of-approvals-and-questions.md).

A client that sends to a daemon whose queue is full waits and reads nothing else meanwhile. A daemon that stops reading is dropped within the silence limit of 60 seconds of ADR 0047 only if it also stops sending. Requests of a client that has left stay with the daemon connection until the daemon answers them or disconnects, and the answers are then dropped.

The protocol gains `ClientId`, `Routing.client`, `Routing.request`, `Routing::new`, `error_code::DAEMON_UNAVAILABLE` and `method::direction`, and `just codegen` carries the new members into `packages/protocol`. `packages/client` gains `errorCode.daemonUnavailable`.
