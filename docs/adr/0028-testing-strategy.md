# 0028. Testing strategy

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia spans three programs, several vendor agents, two version control systems, two database backends and three client platforms. End-to-end behaviour cannot depend on vendor logins in CI, and work is done in focused pull requests by the maintainer and by agents, so each issue needs a verification step an agent can run.

## Decision

Verification has three layers, all reachable from `nix flake check`.

1. **Fake agent.** An `angelia-fake-agent` binary speaks Claude Code stream-json, the Codex App Server protocol and ACP, replaying scripted transcripts. Every Item type in the protocol has a fixture, so every chat card in [ADR 0026](0026-chat-surface.md) and every approval path can be tested without a vendor account.
2. **NixOS VM tests.** One coordinator and two daemons run in VMs with a local bare git remote. These tests cover enrollment, dial-out, workspaces in git and jj, per-task environments and the landing flow.
3. **Browser tests.** Playwright drives the web client against the fake agent.

Unit and integration tests in the Rust crates run with `cargo nextest`. Storage tests run against both SQLite and Postgres, as [ADR 0010](0010-coordinator-storage.md) requires.

Every feature issue names the layer that verifies it in its acceptance criteria.

## Consequences

The fake agent must track changes in each vendor protocol, and a protocol upgrade includes updating its transcripts. VM tests need a Linux builder with KVM in CI. Contributors and agents can verify their work locally with the same command CI runs.
