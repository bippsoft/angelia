# 0043. Client server, login and WebSocket transport

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0008](0008-wire-protocol.md) carries JSON-RPC 2.0 inside a v1 envelope over WebSocket, and it requires one fixed tenant id in a single-tenant deployment without naming it. [ADR 0013](0013-transport-security-and-end-to-end-encryption.md) has the coordinator accept TLS itself, so a single host needs no reverse proxy. [ADR 0033](0033-coordinator-configuration.md) fixes `listenAddress` at `127.0.0.1:8470` and the `tls.certificate` and `tls.key` settings, and [ADR 0034](0034-rustls-crypto-provider.md) installs `aws-lc-rs` as the process default rustls provider. [ADR 0039](0039-local-owner-bootstrap-and-sessions.md) provides `Accounts::bootstrap_owner`, `login`, `session` and `logout`, and it leaves three duties to the server. It has to bound concurrent logins, since each Argon2id check holds 64 MiB for about 70 ms. It has to rate-limit failed ones. It has to close a connection at the expiry of its session.

Until this change the coordinator opened its database, armed the bootstrap token and exited. Issue #25 makes it a long-running server, and issues #26, #27 and #51 build daemon connections and first-run setup on top of it.

## Decision

**Crates.** hyper 1 serves HTTP/1.1 with `hyper-util` for the tokio glue, `tokio-tungstenite` 0.30 speaks WebSocket on the upgraded connection, and `tokio-rustls` 0.26 terminates TLS. axum 0.8.9 was the other candidate. It pins `tokio-tungstenite` 0.29, whose `sha1` 0.10 brings a second copy of `digest`, `block-buffer`, `crypto-common` and `cpufeatures` beside the 0.11 line the workspace already uses, and `cargo deny` rejects each under `multiple-versions = "deny"`. `tokio-tungstenite` 0.30 uses `sha1` 0.11. Its `rand` 0.10 needs only a skip for `rand` 0.9 and `rand_core` 0.9, which `opentelemetry_sdk` 0.33 still uses. The server has five routes, so a router crate would add little. A later need such as serving the web build can revisit axum once it moves to `tokio-tungstenite` 0.30.

**Listener.** The coordinator listens on `listenAddress` and speaks HTTP/1.1 only, since browsers open WebSockets over HTTP/1.1. With `tls.certificate` and the `tls.key` secret set, every connection is TLS 1.2 or 1.3 on the process default provider, and ALPN offers `http/1.1`. Without them the listener speaks plain HTTP, which is meant for loopback or a reverse proxy that terminates TLS. A client has 10 seconds for the TLS handshake and 10 seconds for the headers of each request. At most 1024 connections are open at once, and a connection beyond that is closed on accept. SIGTERM or SIGINT stops accepting, closes each WebSocket with code 1001, waits up to 5 seconds for connections to end and exits 0, which is a clean stop under `Restart=on-failure`.

**Endpoints.** Every body is JSON. Every answer carries `Cache-Control: no-store`, and an error is `{"error": <code>, "message": <text>}` with a stable snake_case code.

| Method | Path | Answer |
| --- | --- | --- |
| `GET` | `/api/v1/status` | `protocol_version`, `tenant` and `owner_exists`, without authentication |
| `POST` | `/api/v1/bootstrap` | `token`, `password`, optional `username` and `display_name`. Creates the owner, then logs in |
| `POST` | `/api/v1/login` | `username` and `password`. Returns `token` and `session` |
| `POST` | `/api/v1/logout` | Ends the presented session with 204 and clears the cookie |
| `GET` | `/api/v1/ws` | Upgrades to WebSocket for a valid session |

The `session` member is the `AccountSession` of `angelia-protocol`, which names the tenant, the user id, the username, the display name and the expiry in Unix seconds. A request body is at most 8 KiB, a body that is not `application/json` is refused with 415, and a WebSocket message is at most 16 MiB.

**Authentication.** A login sets the cookie `angelia_session` with `Path=/api/v1`, `HttpOnly`, `SameSite=Strict` and a `Max-Age` that ends with the session, plus `Secure` when the listener speaks TLS. The upgrade and the logout take the session from `Authorization: Bearer`, which the CLI, the desktop app and tests send, or else from that cookie, which a browser sends on its own. A browser cannot set headers on a WebSocket, so the cookie is the browser's only means. When the session comes from the cookie and the request carries `Origin`, the origin's host and port must equal `Host`, so a page on another site cannot open a WebSocket with the owner's cookie. A JSON body needs a CORS preflight that the coordinator never answers, so another site cannot post to the login endpoints either.

An upgrade without a valid session is refused with 401 and `WWW-Authenticate: Bearer` before the handshake headers are read. A valid session gets 101 and a connection that the coordinator closes at the session's `expires_at` with code 4001. A logout closes every open connection of its session with code 4002, through a broadcast that each connection checks against the SHA-256 digest of its token. A connection that misses broadcasts asks storage whether its session still exists.

**Login limits.** At most two password checks run at once, so Argon2id holds at most 128 MiB. A login or bootstrap that finds both slots taken is refused at once with 503 and `Retry-After: 1` instead of queued, so a flood cannot build up waiting requests. Failed attempts drain two token buckets before any hash runs. Each client address may fail 5 times in a burst and once more every 12 seconds, and all clients together may fail 20 times in a burst and once more every 3 seconds. An attempt that finds either bucket empty gets 429 with `Retry-After` in seconds. An attempt takes a token from both buckets first and gives them back when it succeeds, so only failures count. For a bootstrap, only a refused token counts as a failure. At most 4096 addresses are tracked, and buckets that have refilled are dropped first. Behind a reverse proxy every client has the proxy's address, so the address bucket then limits everyone together. The global bucket bounds an online guess at about 28,800 a day, which a password of at least 15 characters under ADR 0039 survives.

**First-run setup.** `POST /api/v1/bootstrap` calls `Accounts::bootstrap_owner` with the token the coordinator logged or read at start, then logs in as the new owner and answers as a login does. A refused bootstrap answers 409 `owner_exists`, 403 with `no_bootstrap_token`, `invalid_bootstrap_token` or `bootstrap_token_expired`, or 400 `invalid_password`. The `angelia-coordinator owner bootstrap` subcommand stays for hosts without a browser, and it runs beside the server against the same SQLite database.

**Envelopes.** Each WebSocket text message is one envelope. An envelope from another protocol version is answered, never dropped, with a current-version envelope whose payload is an error response with code -32000 and `{"found": <n>, "supported": [1]}` as data. Text that is not JSON is a parse error. An envelope of the wrong shape, a malformed frame, a kind that differs from the payload method, a binary message and a request naming another tenant are invalid requests. Each error echoes the request id and the routing kind when the text still names them, and `null` and an empty kind when it does not. The connection stays open after each error. A request for `account/session` is answered with the session. Every other request is answered with method not found until #26 and #27 route to daemons. Notifications and responses from a client are ignored, since the coordinator sends clients no requests yet. Each envelope gets a span whose parent is the envelope's `traceparent`, through `trace_context`, and the answer carries the `traceparent` of that span.

**Tenant.** The single tenant's id is `default`. `angelia_coordinator::tenant::SINGLE_TENANT` is the one place it is defined, and the login answer and `account/session` return it, so clients do not hard-code it.

**Protocol.** `angelia-protocol` gains the `account/session` method with the direction `client_to_coordinator`, the `AccountSessionParams` and `AccountSession` types, the code `error_code::UNSUPPORTED_VERSION` of -32000, and the `UnsupportedVersionData` type. `just codegen` carries all of them into `packages/protocol`, so the web client gets the session and error types from the schema.

**Deployment.** The OCI image of [ADR 0031](0031-coordinator-package-and-oci-image.md) exposes `8470/tcp` and sets `ANGELIA_COORDINATOR_LISTEN_ADDRESS` to `0.0.0.0:8470`, since loopback inside a container cannot be reached from outside it. The NixOS module keeps the coordinator's default of `127.0.0.1:8470`.

## Consequences

The daemon connection of #26 and #27 can add its own upgrade path and its own enrollment token on this listener, and it reuses the envelope handling, the connection limit and the shutdown. Routing a request to a daemon replaces the method-not-found answer for the methods `method.rs` marks `client_to_daemon`. The coordinator does not yet send clients requests or notifications, so a connection writes only answers. Pushing daemon events needs an outgoing queue per connection.

The web client of #51 can call `GET /api/v1/status` to choose between setup and login, post the bootstrap token and password to `/api/v1/bootstrap` or the credentials to `/api/v1/login`, and then open `/api/v1/ws`, which the cookie authenticates. It reads its tenant and the session expiry from the answer and logs in again when it sees close code 4001. The HTTP bodies other than `AccountSession` are not in the generated TypeScript, so the web client declares them until they move into `angelia-protocol`.

The coordinator does not serve the web build from `ANGELIA_WEB_DIR` yet. A web client served from another origin cannot authenticate the WebSocket with the cookie, since the origin check and `SameSite=Strict` refuse it, so the web build has to come from the coordinator or from a reverse proxy on the same origin.

Clients behind one reverse proxy share one address bucket, and an attacker who exhausts it also locks out the owner for up to a minute. A session lasts seven days, so the owner rarely needs to log in during such an attack. Trusting a forwarded client address from a proxy is left to a later change, since the coordinator has no setting that names a trusted proxy.

Session tokens travel in a header or a cookie and never in a URL, so access logs and browser history do not hold them.
