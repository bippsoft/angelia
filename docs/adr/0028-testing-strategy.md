# 0028. Testing strategy

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-29, the VM test runs its second daemon on a second host under issue #49

## Context

Angelia spans three programs, several vendor agents, two version control systems, two database backends and three client platforms. End-to-end behavior cannot depend on vendor logins in CI, and work is done in focused pull requests by the maintainer and by agents, so each issue needs a verification step an agent can run.

## Decision

Verification has three layers, all reachable from `nix flake check`.

1. **Fake agent.** An `angelia-fake-agent` binary speaks Claude Code stream-json, the Codex App Server protocol and ACP, replaying scripted transcripts. Every Item type in the protocol has a fixture, so every chat card in [ADR 0026](0026-chat-surface.md) and every approval path can be tested without a vendor account.
2. **NixOS VM tests.** One coordinator and two daemons run in VMs with a local bare git remote. These tests cover enrollment, dial-out, workspaces in git and jj, per-task environments and the landing flow.
3. **Browser tests.** Playwright drives the web client against the fake agent.

Unit and integration tests in the Rust crates run with `cargo nextest`. Storage tests run against both SQLite and Postgres, as [ADR 0010](0010-coordinator-storage.md) requires.

Every feature issue names the layer that verifies it in its acceptance criteria.

## Consequences

The fake agent must track changes in each vendor protocol, and a protocol upgrade includes updating its transcripts.

The VM test `checks.nixos-modules` in `nix/tests/modules.nix` has two nodes. `machine` runs the coordinator and the first daemon, and `devhost` runs the second daemon, which dials the coordinator across the test network. The coordinator in the test therefore listens on `0.0.0.0:8470` over plain HTTP, which the test network allows and a deployment across hosts replaces with TLS or a reverse proxy. Each node has its own local bare remote in its daemon's state directory. The second daemon enrolls, runs a task through two turns of the fake agent and lands one signed commit, and the test checks that every request reaches the daemon it names and that every message of the daemon's thread names it. VM tests need a Linux builder with KVM in CI. Contributors and agents can verify their work locally with the same command CI runs.
