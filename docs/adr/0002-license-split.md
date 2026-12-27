# 0002. License split between the coordinator and everything else

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-23, `webpki-root-certs` exception added under ADR 0034
- Amended: 2026-12-23, `isbot` exception added under ADR 0046
- Amended: 2026-12-23, five MPL-2.0 exceptions for the desktop app added under ADR 0053
- Amended: 2026-12-26, two OFL-1.1 font exceptions added under ADR 0064
- Amended: 2026-12-27, color values of the built-in palettes under #121

## Context

The license decides two things for us. It decides what third-party code we may reuse, and it decides whether someone else can run our coordinator as a closed hosted service. Open-source OIDC multi-tenancy for an agent harness is one of the gaps this product fills, and the coordinator is the piece that implements it. The daemon, the client and the protocol crates are the pieces other people are most likely to embed or build against, so restrictive terms there would slow adoption without protecting anything we need to protect.

## Decision

The repository uses two licenses.

- `angelia-coordinator` and any crate used only by it are licensed under AGPL-3.0.
- The daemon, the clients, the protocol crates and every shared library are licensed under Apache-2.0.

Each crate states its license explicitly in its own `Cargo.toml`, and each JavaScript package does the same in its `package.json`. `cargo-deny` and a JavaScript license check run in CI and enforce the set of licenses each component may depend on, so an Apache-2.0 crate cannot pull in an AGPL dependency by accident.

Build-time dependencies that never ship in a published artifact may carry MPL-2.0 or CC-BY-4.0, but only through a named per-package exception in the license check. Today these are `lightningcss`, pulled in by `vite`, and `caniuse-lite`, pulled in by `eslint-plugin-react-hooks`.

`isbot` may carry the Unlicense through the same kind of named exception. `@tanstack/react-router` depends on it, and only the router's server-side rendering entry imports it, so the web bundle never holds it, as [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md) records.

`webpki-root-certs` may carry CDLA-Permissive-2.0 through the same kind of named exception. It is Mozilla's root certificate list as data, and `rustls-platform-verifier` builds it only for `wasm32`, which no Angelia program targets, as [ADR 0034](0034-rustls-crypto-provider.md) records.

The desktop app may carry five MPL-2.0 crates through named exceptions in `apps/desktop/deny.toml`, which [ADR 0053](0053-desktop-app.md) makes the deny configuration of its own Cargo workspace. `option-ext` ships in the binary, since `tauri` reads the user's directories through `dirs` and `dirs-sys`, which needs it. `cssparser`, `cssparser-macros`, `dtoa-short` and `selectors` run only at build time, when `tauri-build` and `tauri-codegen` parse the HTML of the web build. Each crate ships unmodified, and MPL-2.0 applies per file, so it covers the files of those crates and sets no terms for the rest of the app. The exceptions hold for the desktop workspace alone, and the root `deny.toml` does not name them.

`@fontsource/ibm-plex-sans` and `@fontsource/geist-mono` may carry OFL-1.1 through the same kind of named exception, although their font files ship in the web bundle. They hold IBM Plex Sans and Geist Mono, the default pair of [ADR 0059](0059-interface-design.md). OFL-1.1 covers the font files alone and sets no terms for the code that loads them, and the build ships each license text beside the fonts, as [ADR 0064](0064-font-files-in-the-web-build.md) records.

The built-in palettes of [ADR 0059](0059-interface-design.md) take color values, and no code, from Oxocarbon, Nord, Catppuccin, Gruvbox and GitHub Primer under MIT and from Tokyo Night under Apache-2.0. Both licenses are on the allow list. No package carries the values, so neither license check sees them, and `packages/ui/themes/README.md` records each source and its license instead. The license texts live in `packages/ui/themes/licenses/`, and the web build ships them as `licenses/palettes/`, since both licenses ask that a copy travel with the work.

## Consequences

A party that modifies the coordinator and offers it as a network service must publish those changes. Anyone can embed the daemon or speak the protocol from closed software. Dependencies under AGPL or other copyleft licenses may only enter crates on the coordinator side, which the CI check makes visible at review time. Contributions are accepted under the license of the component they touch.
