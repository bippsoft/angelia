# 0053. Desktop app

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-26, the notification switch and per-device settings in `client.json` under ADR 0060
- Amended: 2026-12-29, the signing screen needs no command of its own under ADR 0079
- Amended: 2026-12-29, `gpg_key`, `gpg_sign` and `gpg_cancel` sign through the local `gpg` under ADR 0082

## Context

Issue #62 wraps the web client of [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md) in a Tauri 2 app, as [ADR 0025](0025-frontend-stack.md) plans, and builds it for macOS and Linux first under [ADR 0006](0006-platform-targets.md). Issues #63 and #64 then add the signing screen and signing through the local `gpg`, and [ADR 0020](0020-landing-flow.md) requires that screen to derive every field it shows from the raw payload.

Tauri does not pass the dependency checks of the server workspace. With `tauri` 2.13.1 added to the root workspace, `cargo deny check` refused five MPL-2.0 crates and found duplicate versions that no update removes, since every crate that brings one is at its latest release. `option-ext` arrives through `dirs`, which `tauri` always uses, so it ships in the binary. `cssparser`, `cssparser-macros`, `dtoa-short` and `selectors` arrive through `dom_query` under `tauri-build` and `tauri-codegen`, so they run only at build time. Some duplicates were against the server workspace, such as `toml` 0.8 under `figment` beside `toml` 1 under `tauri-utils`, and `schemars` 1 beside `schemars` 0.8 under `tauri-utils`. The rest were inside Tauri's own graph, and several of those build only for Android. `ring` stayed out of the graph.

## Decision

**Workspace.** `apps/desktop` is its own Cargo workspace with its own `Cargo.lock` and `deny.toml`, and the root `Cargo.toml` excludes it. Its one crate, `angelia-desktop`, is under Apache-2.0 and depends on no Angelia crate, so the two graphs share no lockfile and no version constraint. The root `deny.toml` stays as it was.

**Dependency checks.** `apps/desktop/deny.toml` keeps the allow list, the `ring` ban and the source rules of the root file. It admits the five MPL-2.0 crates through one exception each, which [ADR 0002](0002-license-split.md) names, and it allows MPL-2.0 for no other crate. `[graph] targets` holds the three systems of `flake.nix`, so duplicates that build only for Android or Windows drop out. Five skips remain, and each names the crate that still requires the older version.

| Older version | Required by |
| --- | --- |
| `base64` 0.21 | `swift-rs` 1.0.9, which `tauri` uses on macOS |
| `getrandom` 0.3 | `tauri` 2.13 |
| `miniz_oxide` 0.8 | `png` 0.18, which decodes the icons |
| `syn` 2 | `derive_more-impl` under `selectors`, and other proc macros |
| `system-deps` 7 | `soup3-sys` 0.9, which `wry` uses on Linux |

The `desktop-deny` flake check runs the licenses, bans and sources checks on this workspace beside `rust-deny`, and the CI advisories job runs `cargo deny check advisories` in both workspaces. A platform the app is built for joins `[graph] targets` first, so its graph is checked before it ships.

**Web build.** The app embeds `packages.web` from `nix/web.nix` as its `frontendDist`, which is the same build the coordinator serves. `apps/desktop` has no `package.json` and no second entry point, so a screen added to `apps/web` reaches both clients. The app loads that build from its own origin and never navigates to the coordinator, so the code that runs in the window is the code that shipped with the app. The signing screen of #63 depends on this, since a page the coordinator served could render whatever the coordinator chose.

**Origin and session.** The window's origin is `tauri://localhost` on macOS and Linux, so it is neither the coordinator's origin nor an origin the coordinator lists. The coordinator's allowed origins, its cookie and its CORS behavior stay as they are, and the app reaches the coordinator from Rust instead of from the page. The cookie is `SameSite=Strict` and the upgrade checks `Origin` against `Host` for a cookie, so a page on this origin cannot use it, and a JSON post from it would need a CORS preflight that the coordinator never answers. Requests from Rust carry no `Origin`, and they send the session as `Authorization: Bearer`, which ADR 0043 accepts on every authenticated path. The Rust side takes `token` out of a successful login or bootstrap answer before the page sees it, keeps it in memory and forgets it on logout. Script in the window therefore never holds a token, and the app asks for the password again after each start.

**Coordinator connection.** Four commands carry the traffic. `coordinator_request` sends a `GET` or `POST` to a path under `/api/v1/` through reqwest, follows no redirect, and answers with the status, `Retry-After` and the body. `coordinator_connect` opens `/api/v1/ws` through tokio-tungstenite and reports open, each text message and the close on a Tauri channel, with code 1006 for a connection that ended without one, as a browser does. `coordinator_send` and `coordinator_close` act on an open socket by its id. Both clients use rustls with the aws-lc-rs provider of [ADR 0034](0034-rustls-crypto-provider.md) and the platform verifier, so `ring` stays banned in this workspace too. In the page, `apps/web/src/platform.ts` checks `isTauri()` from `@tauri-apps/api` and hands `CoordinatorApi` and `ProtocolClient` a fetch function and a `Connect` function that call these commands. The reconnect, the subscriptions and the diagnosis of a refused upgrade of ADR 0046 run unchanged.

**Configuration.** The app connects to the coordinator in `ANGELIA_COORDINATOR_URL`, or else to `coordinatorUrl` in `settings.json` in its configuration directory, which is `~/Library/Application Support/io.github.bippsoft.angelia` on macOS and `~/.config/io.github.bippsoft.angelia` on Linux. The URL is `http` or `https` with a host and a port only. Without one, every request fails with a message naming both places, and the root screen shows it.

**Passkeys.** The desktop app offers no passkey login and no passkey list, and the password is its login. Under [ADR 0050](0050-passkeys-for-the-owner.md) a WebAuthn origin must be `https`, or `http` on `localhost`, and its host must lie under `webauthn.rpId`, which `tauri://localhost` cannot meet. WebKitGTK has no WebAuthn, and WKWebView allows it only to apps with an associated domain entitlement. Passkeys on the desktop need a native ceremony through the platform authenticator, which a later record can take up.

**Notifications.** The Rust command `notify` shows a native notification through `tauri-plugin-notification`, and the page calls it while the window does not have focus. An `approval/request` from a daemon raises one with the approval's title, which the page sees through `ProtocolClient.observe` beside whatever handler answers it. A `turn/completed` raises one with the turn's status. The page gets no permission of the plugin, so it cannot schedule or remove notifications itself. Under [ADR 0060](0060-client-settings.md) the `notifications` setting of the device, on by default, switches both off.

**Package.** `packages.desktop` runs `cargo tauri build` through the `cargo-tauri.hook` of nixpkgs. On macOS it installs `Applications/Angelia.app` and links its binary as `bin/angelia-desktop`. On Linux it installs the tree of the `.deb` bundle, wrapped by `wrapGAppsHook4` with `webkitgtk_4_1` and `glib-networking`. The `desktop` flake check builds the package and runs the crate's unit tests. The `desktop-clippy` check runs `cargo clippy --all-targets -- -D warnings` on the workspace, as `rust-clippy` does on the server workspace. A headless smoke test would need a display server and a WebKit session inside the build sandbox, so the check stops at a compiled and bundled app.

**Capabilities.** `build.rs` declares an app manifest, so Tauri checks each of the app's own commands against `capabilities/main.json`. That capability applies to the `main` window and to local content only. It allows the five commands above and grants no `core` permission and no plugin permission. ADR 0060 adds `device_settings_read` and `device_settings_write`, which read `client.json` in the configuration directory and replace one of its per-device keys. They never touch `settings.json`, so the page cannot change `coordinatorUrl`. The content security policy is the coordinator's policy for HTML with `connect-src` limited to Tauri's IPC.

## Consequences

The desktop graph updates on its own schedule, and a `cargo update` in the root workspace does not touch it. A crate both workspaces use, such as `serde`, can sit at different versions in the two lockfiles, which costs nothing since the two never link together. Each skip is dropped once the crate it names moves to the newer version.

Windows is a target of ADR 0006 and is not built yet. Adding it means adding its triple to `[graph] targets` and resolving the duplicates that appear there.

The coordinator needs no change for the desktop app, and nothing on it names the desktop origin. A session token lives only as long as the app process. Keeping it across restarts would put it in the operating system keychain, which this record leaves for later. The app loads `themes.json` from its own bundle, so themes a deployment supplies through `packages.web.withThemes` reach the desktop app only when the package is built from that themed build.

The signing screen of #63 parses the payload in the page and adds no command, as [ADR 0079](0079-signing-screen.md) records. The `gpg` signing of #64 adds `gpg_key`, `gpg_sign` and `gpg_cancel` and names each one in `capabilities/main.json`, so the page gains exactly the access that issue needs, as [ADR 0082](0082-signing-through-the-local-gpg.md) records.

The `desktop` check compiles the whole Tauri graph whenever `apps/desktop/Cargo.lock` changes, and it rebuilds the app whenever the web build changes.
