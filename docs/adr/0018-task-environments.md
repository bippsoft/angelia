# 0018. Task environments

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-26, the flake cache key covers `flake.nix` and every tracked `.nix` file under ADR 0062
- Amended: 2026-12-27, the fallback flake, its key and the protected flake files under ADR 0066

## Context

Angelia is Nix-native, so an agent works inside the environment the project declares and not inside whatever the host has installed. Users enter those environments in two ways, `nix develop` and direnv, and both have to produce the same result for the agent as for the user's own shell in the same worktree.

Agents edit Nix poorly and evaluation is slow, so the environment has to be ready before the agent starts. An `.envrc` runs arbitrary shell, and direnv's allow list is keyed by file path and content hash. Every task worktree is a new path, so direnv's own approvals never carry over.

## Decision

Before an agent starts, the daemon resolves and builds the task environment in this order:

1. An `.envrc`, through `direnv export json` inside the worktree.
2. The project flake's `devShells.default`, or a shell named in project configuration.
3. `devenv.nix`.
4. A fallback flake generated from Angelia project configuration, for repositories with no Nix.

Flake and fallback environments are built with `nix print-dev-env`. A flake shell is cached under a key that covers the system, the flake output, `flake.lock` and every `.nix` file git tracks in the workspace, so a change to `flake.nix` that leaves `flake.lock` unchanged still rebuilds the shell. [ADR 0062](0062-flake-devshell-environments.md) defines that key, the project configuration that names a shell and the status a client receives. The fallback flake lives in the daemon's state directory, takes the daemon's own nixpkgs as its input and is cached under a key over its generated text, which [ADR 0066](0066-generated-fallback-flakes.md) defines with the `packages` of project configuration. The agent process is launched inside the result.

The daemon allows an `.envrc` only when its content hash matches a hash the user approved for that repository. A changed `.envrc`, including one an agent edited, becomes an approval request in the UI and is never allowed automatically.

During a task the agent may not edit `flake.nix` or `flake.lock`, and ADR 0066 clears their write bits in the task workspace before the environment resolves. Environment changes go through Nix MCP tools that arrive in M2, and drift in `flake.lock` is flagged in the UI.

The first slice covers `.envrc`, the flake shell and the fallback. devenv support, the Nix MCP tools and a binary cache per coordinator belong to M2. Sandbox tiers generated from the same configuration belong to M3.

## Consequences

Agents start in a reproducible toolchain that they cannot change silently. The approval of `.envrc` hashes closes the path where an agent edits `.envrc` to run code outside its sandbox on the next start. Environment state becomes data the UI can show beside each session.
