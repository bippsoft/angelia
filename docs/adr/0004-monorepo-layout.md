# 0004. Monorepo layout

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-23, the desktop app as a second Cargo workspace under ADR 0053

## Context

The wire protocol changes in lockstep across all three programs and the clients. A change to a message type touches the Rust types, the generated TypeScript, the daemon, the coordinator and the web client at once. Separate repositories would turn each such change into several coordinated pull requests, while one repository makes it one atomic change.

## Decision

Everything lives in one repository with this layout.

- `crates/` holds one Cargo workspace. Crates are named `angelia-*`, and shared dependency versions are declared once in `[workspace.dependencies]`.
- `apps/` holds `web`, `desktop` (the Tauri shell around `web`) and later `mobile`. `apps/desktop` is a second Cargo workspace with its own `Cargo.lock` and `deny.toml`, which the root workspace excludes, so the Tauri graph stays apart from the programs in `crates/`, as [ADR 0053](0053-desktop-app.md) records.
- `packages/` holds `ui` and `protocol`, which is the generated TypeScript form of the protocol types. JavaScript uses a pnpm workspace, with no Turborepo until build times call for it.
- `nix/` holds the modules and packages. The flake uses `flake-parts`, builds Rust with `crane`, formats with `treefmt-nix` and runs hooks through `git-hooks.nix`. Its devShell is the environment for working on this repository, and `.envrc` contains `use flake`.
- An `xtask` crate regenerates the TypeScript types and JSON Schema, and CI fails when the committed output differs.
- `docs/design.md` is the agreed plan, and `docs/adr/` holds one record per decision.

Commands are tied together by a hierarchy of justfiles. The root `justfile` offers the common entry points and delegates to justfiles in subprojects such as `crates/`, `apps/web` and `nix/`, each of which can also be run on its own. CI runs `nix flake check` on GitHub Actions with a Cachix cache, and that check covers clippy, `cargo nextest`, `cargo-deny`, the web typecheck and lint, and the codegen drift check. The `cargo-deny` advisories check needs the network, so it runs in a separate CI job on every pull request, every push to `main` and once a day.

## Consequences

A protocol change is one pull request, and drift between Rust and TypeScript types fails CI. Contributors enter the environment with `direnv` or `nix develop` and reach every task through `just`. The repository grows large, which the per-directory justfiles keep navigable.
