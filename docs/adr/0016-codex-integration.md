# 0016. Codex integration

- Status: Accepted
- Date: 2026-12-19

## Context

Codex exposes the App Server, a bidirectional protocol that its own clients use. Messages follow JSON-RPC 2.0 without the `jsonrpc` field. The default transport is JSON lines over stdio, and a WebSocket transport through `--listen ws://IP:PORT` is documented as experimental and unsupported. The protocol models sessions as threads, turns and items, and approvals arrive as server-initiated requests.

The official protocol types live in `codex-rs/app-server-protocol` inside the `openai/codex` repository. A crate named `codex-app-server-protocol` exists on crates.io, at 0.63.0, but it was published from a fork and is not official. The supported way to obtain the schema is `codex app-server generate-json-schema` or `generate-ts`, which emit types matching the installed binary.

`codex-acp` also exists, which would put Codex behind the generic ACP adapter.

## Decision

The daemon drives Codex through the App Server over stdio.

The Codex binary is pinned through Nix. A Nix build runs `codex app-server generate-json-schema` with that pinned binary, and an `xtask` command generates Rust types from its output ([ADR 0044](0044-codex-app-server-code-generation.md)). The schema and the generated types are committed, and CI fails when they differ from a fresh generation, using the same drift check as [ADR 0004](0004-monorepo-layout.md).

The adapter maps Codex threads, turns and items onto Angelia's own Thread, Turn and Item model from [ADR 0008](0008-wire-protocol.md), and maps Codex approval requests onto the approval flow in [ADR 0019](0019-agent-permissions-and-approval-rules.md).

The daemon does not depend on the forked crate and does not use `codex-acp`.

## Consequences

A Codex upgrade is a change to the Nix pin plus a regenerated schema, so protocol changes show up as a reviewable diff in one pull request. The experimental WebSocket transport is avoided. Codex subscription login happens inside the binary on the daemon host, which keeps credentials off the coordinator in the same way as [ADR 0015](0015-claude-code-integration.md).
