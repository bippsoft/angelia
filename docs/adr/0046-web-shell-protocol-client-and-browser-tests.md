# 0046. Web shell, protocol client and browser tests

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-23, styling under ADR 0048
- Amended: 2026-12-29, the daemon and the fake agent in one spec under issue #50

## Context

[ADR 0043](0043-client-server-and-websocket-transport.md) gave the coordinator its login endpoints and JSON-RPC over WebSocket, and it left three things to the web client. The web build has to come from the coordinator's own origin, since the session cookie is `SameSite=Strict` and the upgrade checks `Origin` against `Host`. The client has to choose between first-run setup and login from `GET /api/v1/status`. It has to log in again when the coordinator closes the connection with 4001 or 4002. [ADR 0031](0031-coordinator-package-and-oci-image.md) already copies the web build into the coordinator package and points `ANGELIA_WEB_DIR` at it, and nothing served it.

[ADR 0025](0025-frontend-stack.md) names TanStack Router and TanStack Query. [ADR 0028](0028-testing-strategy.md) names Playwright for browser tests, and issue #50 will drive the chat surface through it against the fake agent. The chat surface starts with #52 and the desktop app with #62, and both build on this shell.

A browser hides two facts the client needs. The session cookie is `HttpOnly`, so script cannot tell whether a session exists. A refused WebSocket upgrade surfaces only as close code 1006, so script cannot tell a 401 from a coordinator that is down.

The protocol has no subscription methods yet, while the chat surface will subscribe to threads and must hold those subscriptions across a coordinator restart.

## Decision

**Serving the build.** The coordinator answers every `GET` and `HEAD` outside `/api/` from `ANGELIA_WEB_DIR`, in `server/web.rs`. A path that names a file gets it. A path with no extension that names no file is a client route and gets `index.html`. A missing file with an extension, or any missing path under `/assets/`, is a JSON 404, so a stale script reference never receives HTML. The request path is percent-decoded, and a segment of `.` or `..`, one starting with a dot, or one holding a backslash or NUL is refused. The file found is resolved through symbolic links and must still lie inside the canonical build directory. Files under `/assets/` carry content hashes from Vite and are `Cache-Control: public, max-age=31536000, immutable`. Every other file is `no-cache` with a SHA-256 `ETag` and answers `If-None-Match` with 304. Every answer carries `X-Content-Type-Options: nosniff`, and HTML carries `Content-Security-Policy: default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; object-src 'none'`. A configured directory without `index.html` stops the coordinator at start, and without `ANGELIA_WEB_DIR` only the API answers.

**Routes.** Routes are built in code with `createRoute`, so no router plugin enters the build. The root route reads the status through `queryClient.query` and stops with an error when its `protocol_version` is not 1.

| Path | Screen | Guard |
| --- | --- | --- |
| `/setup` | Bootstrap token, username, display name and password | Redirects to `/login` once the owner exists |
| `/login` | Username and password, with `redirect` and `reason` in the search | Redirects to `/setup` while no owner exists |
| `/` | The shell, which shows the connection state and the session | A pathless `shell` route that needs a session |

`redirect` is accepted only as a path on the same origin. The shell route opens the WebSocket and calls `account/session` in its `beforeLoad`. A working connection is how the client learns it is logged in, and the client never stores the token from the login answer. Logout stops the client before it posts `/api/v1/logout`, so the 4002 that follows is not read as a logout from elsewhere.

**Protocol client.** `@angelia/client` in `packages/client` holds the HTTP calls and `ProtocolClient`, and it depends only on `@angelia/protocol`. The HTTP bodies other than `AccountSession` are declared there until they move into `angelia-protocol`.

- **Envelopes.** Each request goes out as a v1 envelope whose `routing.tenant` is the tenant from the status answer and whose `routing.kind` is the method. Ids are integers that increase for the life of the client, so a late answer never matches a newer request.
- **Types.** `request` and `subscribe` take only methods whose direction in the generated method table is `client_to_daemon` or `client_to_coordinator`, and `handle` and `on` take only `daemon_to_client` ones. Params and results come from the same table.
- **Daemon requests.** A request from the daemon goes to the handler registered for its method, and one without a handler is answered with -32601.
- **Transport.** A `Connect` function opens the transport, and the browser's `WebSocket` is the default, so the desktop app can supply its own.
- **Reconnect.** After a drop the client waits 500 ms, doubling with each failed attempt up to 30 s, and draws up to half of each wait at random. A successful open resets the count, and `retryNow` skips a wait. Requests already sent when the connection drops fail with `ConnectionLostError`, since the client cannot know whether the peer acted on them. Requests made while the connection is down wait for the next open. Every request times out after 30 s, waiting time included.
- **Subscriptions.** `subscribe` registers a request in a registry. It is sent at once when the connection is open and again after every open, in registration order and before queued requests. The returned function removes it. Until subscription methods exist the app registers one entry, `account/session`, so a reconnect refreshes the session it shows.
- **Ending.** Close codes 4001 and 4002 end the connection without a retry. A socket that closes before it opened makes the client call `GET /api/v1/ws` over plain HTTP. The coordinator checks the session before the upgrade headers, so it answers 401 without a session, 403 from another origin and 426 otherwise, and 401 or 403 ends the connection. Any -32000 answer ends it too, with the `found` and `supported` versions from its data. A transport that throws when asked to open, as `WebSocket` does for a malformed URL, ends it as well.

**Errors.** The shell sends the user to `/login` with a notice after 4001, 4002 or a refused upgrade on a session it held. A -32000 answer, a 403 upgrade or a transport that cannot open is shown in place of the shell with the versions, the code or the transport's message. Error answers that match no request and malformed messages are listed in the shell until dismissed. HTTP errors on the setup and login screens are shown by their stable code, with `Retry-After` for 429.

**Dependencies.** `@tanstack/react-router` 1.171 and `@tanstack/react-query` 5.108 are MIT licensed, and `@playwright/test` 1.65.2 is Apache-2.0. The router depends on `isbot`, which carries the Unlicense and which only its server-side rendering entry imports. The web client renders only in the browser and the built bundle holds no code from `isbot`, so it passes the license check through a named exception under [ADR 0002](0002-license-split.md). Each version is older than the default `minimumReleaseAge` of pnpm 12, one day, when it was added.

**Browser tests.** Playwright runs Chromium's headless shell from `playwright-driver.browsers` in nixpkgs, through `PLAYWRIGHT_BROWSERS_PATH`, so it downloads nothing. `nix/playwright.nix` asserts that the nixpkgs driver and `@playwright/test` are the same version. Each test starts its own `angelia-coordinator` with a fresh state directory, a free port, a configured bootstrap token and `ANGELIA_WEB_DIR` pointing at the build, so tests run in parallel and one can stop and restart its coordinator. The suite covers setup, login, logout, a logout elsewhere, close code 4001, reconnect after a restart, a refused upgrade and an unsupported version. The close code and the unsupported version go through `page.routeWebSocket`, which closes the page's socket with 4001 or rewrites each envelope the page sends to version 2. The refused upgrade clears the cookies before a restart.

The suite is the `web-e2e` flake check, built on every system against `angelia-coordinator-unwrapped` and `packages.web`. Chromium needs a fontconfig file, and the build sandbox has none, so the check sets `FONTCONFIG_FILE` to one naming the DejaVu fonts. Both required jobs, `nix flake check (x86_64-linux)` and `nix flake check (aarch64-linux)`, build it, since it needs no KVM, so the ruleset in `docs/github/ruleset-main.json` keeps its names. A separate CI job would have needed a new required name and a second build of the coordinator. The macOS job builds it too, without the sandbox, which is the Nix default on macOS. `just apps::e2e` runs the same suite from the devShell against a debug build. The unit tests of `@angelia/client` run on Node's own test runner as the `web-test` check.

**The daemon and the fake agent.** Issue #50 asks for one test that runs a prompt, its approval and a review against a coordinator, a daemon and the fake agent. The other specs answer the daemon's side from TypeScript, as [ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) records, since a turn needs a task environment and the check builds no Nix shell. `apps/web/e2e/fake-agent.spec.ts` starts the real `angelia-daemon` through `apps/web/e2e/host.ts`, which enrolls it with a join token and gives it a git repository and an agent directory whose `claude` is a link to `angelia-fake-agent`. The repository's `.envrc` only exports a variable, so the test approves it in the preparation view and direnv loads it without a build. The fake agent replays `apps/web/e2e/transcripts/prompt-approval-review.toml`. Its Write waits in the approval dock until the test approves it, and its second turn expects the exact prompt the daemon renders from a review comment under [ADR 0075](0075-review-comments.md), so a change to that rendering fails the test. The fake agent runs no tool, so the test writes the file the allowed Write names before it opens the review.

The helper closes its own protocol client before the first turn, since a client without an `approval/request` handler answers with method not found and the daemon takes the first answer. The page is connected before the daemon sends its request, so the test does not depend on a request reaching a client that connected after it was sent. The `web-e2e` check adds `gitMinimal` and `direnv` to the build and names the daemon and the fake agent through `ANGELIA_E2E_DAEMON` and `ANGELIA_E2E_FAKE_AGENT`, and `just apps::e2e` builds their debug binaries first.

**Failures.** A failed test keeps a screenshot of each page and its trace in `apps/web/test-results/`, the list reporter names each file, and the log of its coordinator and of its daemon are printed with the error. A failed build discards its directory, so `nix build .#checks.<system>.web-e2e --keep-failed` keeps it for reading.

**Styling.** The shell uses one stylesheet of custom properties. The token themes of [ADR 0026](0026-chat-surface.md) arrived with #52 and set those properties, as [ADR 0048](0048-token-themes-glyph-sets-and-command-registry.md) records. Tailwind and shadcn/ui arrive later, with the first component that needs a Radix primitive.

## Consequences

The session cookie works from the coordinator's own origin, so `nix run .#coordinator` serves a working client with no proxy. A stale tab keeps loading its own hashed assets, and a reload picks up a new build after one revalidation of `index.html`. The Vite dev server forwards `/api` and the WebSocket to `ANGELIA_COORDINATOR_URL`, so development keeps one origin as well.

The chat surface of #52 and later issues can call `client.subscribe` with a thread subscription once `angelia-protocol` has one, and the registry replays it after a coordinator restart with no further work. It reads notifications with `client.on` and answers approvals and questions with `client.handle`, and it adds child routes under the `shell` route. #52 also owns the command registry of ADR 0025, and logout becomes a command then. The desktop app of #62 can reuse `@angelia/client` with its own `Connect` function and an `Authorization` header, since a Tauri webview from its own origin cannot send the cookie.

Every route change runs the status check, which is one small `GET` cached for 10 seconds. A refused upgrade costs one extra `GET` of `/api/v1/ws`. The diagnosis depends on the coordinator checking the session before the upgrade headers, which `server/ws.rs` documents and a change there must keep. A request that was in flight across a drop is not resent, so callers that need it resend it or use a subscription.

Each test starts a coordinator with the production Argon2id parameters, so a login costs about 70 ms of the test's time.
