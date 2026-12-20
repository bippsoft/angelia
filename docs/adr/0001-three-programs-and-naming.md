# 0001. Three programs and their names

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia is a Nix-driven agentic development environment whose landing step is a cryptographic act by a human. The product brief splits it into three programs. One runs on development servers and hosts agent sessions. One coordinates several of those servers and holds tasks, tenancy and audit. One is the native client, which offers what a browser cannot, such as access to a hardware signing key. The brief called these `daemon`, `coordinator` and `client`, and we considered `service` as an alternative to `daemon`. `service` collides with the NixOS `services.*` namespace, which would produce `services.angelia-service`, and it describes the coordinator equally well. `agent` collides with the coding agents the product runs.

## Decision

The programs are named as follows.

- `angelia-daemon` runs on each development host, owns workspace state and runs agents.
- `angelia-coordinator` connects one or many daemons into a single system and is the source of truth for tasks, tenancy and audit.
- `angelia` is the command-line client.
- The desktop and mobile application is named Angelia.

The NixOS, nix-darwin and Home Manager options are `services.angelia-daemon` and `services.angelia-coordinator`. Rust crates in the workspace use the `angelia-` prefix. In the user interface a machine running the daemon is called a host, since that is the word a user looks for in a fleet view, while the binary and its documentation keep the name daemon.

## Consequences

Each program has one name across binaries, Nix options, crates and logs, which keeps search and configuration predictable. The word host appears only in the interface, so documentation for operators states once that a host is a machine running `angelia-daemon`. All three programs can run on one machine side by side, which [ADR 0006](0006-platform-targets.md) covers.
