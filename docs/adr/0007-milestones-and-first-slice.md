# 0007. Milestones and the first slice

- Status: Accepted
- Date: 2026-12-19

## Context

The brief describes several years of work. We need one end-to-end slice that proves the architecture before anything widens. Nix is the first product statement, and if it arrives after the session model exists, sessions will assume a mutable host. The slice therefore includes the thin end of Nix from the start.

## Decision

Work is grouped into seven milestones, each with an epic issue.

1. **M0 Bootstrap.** The monorepo skeleton, the flake, the justfiles, CI, the ruleset on this repository, `docs/design.md` and the ADRs.
2. **M1 First slice.** Protocol v1, daemon enrollment and dial-out, jj and git task workspaces, and per-task Nix environments from `.envrc`, a flake `devShell` or a generated fallback. Claude Code through stream-json, Codex through App Server, and the fake agent. Coordinator storage on SQLite and Postgres and a local owner account. The web chat and diff review, the Tauri desktop app, sign-and-land through local `gpg`, and the NixOS, nix-darwin and Home Manager modules.
3. **M2 Identity and fleet.** OIDC, RBAC with a signer role, the GitHub App, the multi-daemon fleet view, devenv environments, Nix MCP tools, a binary cache per coordinator, and the ACP adapter including Claude through API keys.
4. **M3 Sandboxes.** bubblewrap and seatbelt tiers, a microVM tier, and unattended agent modes allowed only behind them.
5. **M4 Mobile.** Tauri mobile, the card transport plugin for NFC and USB-C, PC/SC signing through `openpgp-card` and push notifications.
6. **M5 Multi-tenancy.** Tenants, end-to-end encryption and preparation for load balancing.
7. **M6 Installers and breadth.** `nix profile` and `nix run`, the `curl | sh` installer, Forgejo, SSH signing and the gpg shim.

## Consequences

M1 runs one coordinator and one or more daemons for one owner, with every differentiating feature present in its narrowest form. Later milestones widen features rather than introduce new architecture. Issue detail follows [ADR 0029](0029-issue-tracking-and-pull-requests.md).
