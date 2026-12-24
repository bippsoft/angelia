# 0053. Desktop app

- Status: Accepted
- Date: 2026-12-23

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

**Package.** `packages.desktop` runs `cargo tauri build` through the `cargo-tauri.hook` of nixpkgs. On macOS it installs `Applications/Angelia.app` and links its binary as `bin/angelia-desktop`. On Linux it installs the tree of the `.deb` bundle, wrapped by `wrapGAppsHook4` with `webkitgtk_4_1` and `glib-networking`. The `desktop` flake check builds the package and runs the crate's unit tests. The `desktop-clippy` check runs `cargo clippy --all-targets -- -D warnings` on the workspace, as `rust-clippy` does on the server workspace. A headless smoke test would need a display server and a WebKit session inside the build sandbox, so the check stops at a compiled and bundled app.

**Capabilities.** `build.rs` declares an app manifest, so Tauri checks each of the app's own commands against `capabilities/main.json`. That capability applies to the `main` window and to local content only. It grants no `core` permission and no plugin permission. The content security policy is the coordinator's policy for HTML with `connect-src` limited to Tauri's IPC.

## Consequences

The desktop graph updates on its own schedule, and a `cargo update` in the root workspace does not touch it. A crate both workspaces use, such as `serde`, can sit at different versions in the two lockfiles, which costs nothing since the two never link together. Each skip is dropped once the crate it names moves to the newer version.

Windows is a target of ADR 0006 and is not built yet. Adding it means adding its triple to `[graph] targets` and resolving the duplicates that appear there.

The `desktop` check compiles the whole Tauri graph whenever `apps/desktop/Cargo.lock` changes, and it rebuilds the app whenever the web build changes.
