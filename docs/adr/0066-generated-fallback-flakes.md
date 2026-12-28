# 0066. Generated fallback flakes

- Status: Accepted
- Date: 2026-12-27
- Amended: 2026-12-28, the `devenv` refusal carries its status under ADR 0073

## Context

[ADR 0018](0018-task-environments.md) orders the sources of a task environment as an `.envrc`, the flake `devShell`, `devenv.nix` and last a fallback flake generated from Angelia project configuration for repositories with no Nix. [ADR 0061](0061-envrc-approval-and-loading.md) resolves the first source and [ADR 0062](0062-flake-devshell-environments.md) the second, and a workspace with neither is refused today. devenv belongs to M2. ADR 0062 makes `shell` the first member of project configuration, builds a devShell with `nix print-dev-env` and caches it under `environments/<key>` in the state directory. No record says what the fallback holds, where it lives, which nixpkgs it uses, or how an agent is kept from editing `flake.nix` and `flake.lock`, which ADR 0018 forbids during a task.

A daemon host often has no network that reaches GitHub, and the NixOS VM test of [ADR 0036](0036-nixos-modules.md) has none. A flake whose input is fetched by URL cannot evaluate there. The daemon package is built from this repository's flake, which locks one nixpkgs, and a store path of that nixpkgs evaluates without the network.

[ADR 0057](0057-task-workspaces.md) puts each task workspace in the daemon's state directory, so the daemon can change file modes there without touching the user's own checkout. In M1 an agent runs as the daemon's user without a sandbox, and [ADR 0019](0019-agent-permissions-and-approval-rules.md) keeps it in its default approval mode, where a shell command needs the user's approval.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Project configuration.** Project configuration gains `packages`, a list of nixpkgs attribute paths such as `python3` or `python3Packages.requests`. `repository/register` takes it, `Repository` carries it, and a registration replaces it, so registering without it empties the list. A path joins one or more names with `.`, and a name holds only ASCII letters, digits, `_`, `-`, `+` and `'`. Any other path is invalid params, -32602.

**Source order.** The daemon tries the fallback when the workspace has no `.envrc` and no `flake.nix`. A workspace that has `devenv.nix` and neither of those is refused with `error_code::ENVIRONMENT_REFUSED`, -32007, until devenv arrives in M2, so the fallback never stands in for a source that comes before it. Under [ADR 0073](0073-environment-status-in-the-client.md), the `data` of that refusal is an `EnvironmentStatus` with the source `devenv`, the state `failed` and `devenv.nix` as `shell`. A workspace with none of the three uses the fallback, with an empty `packages` list as well, which gives the shell of `mkShell` alone.

**Generated flake.** The daemon writes a flake whose one input is `nixpkgs`, given as `path:` and the nixpkgs store path, and whose `devShells.<system>.default` is `pkgs.mkShell` with `packages` taken from `nixpkgs.legacyPackages.<system>`. Each name of a path is quoted in the generated Nix, which the allowed characters keep free of escapes. The flake lives in `fallback/<key>/flake.nix` in the state directory, mode 0600. It is never written into the repository or the workspace. The daemon writes it again before every build, so an edit to it lasts only until the next build.

**Nixpkgs.** The store path comes from `ANGELIA_NIXPKGS` in the daemon's environment. The daemon package wraps its binary with `makeBinaryWrapper` and `--set-default ANGELIA_NIXPKGS` naming the nixpkgs this repository's flake locks, so the daemon's closure holds that nixpkgs on NixOS, nix-darwin and Home Manager alike, and an operator can point the variable elsewhere. The daemon refuses the fallback with -32007 when the variable is unset or is not an absolute path of ASCII letters, digits, `/`, `.`, `_`, `+` and `-`.

**Build and cache.** The fallback builds with the command, flags, progress notifications, timeout, variable filter and `PATH` order of ADR 0062, on `path:<dir>#devShells.<system>.default`. `EnvironmentSource` gains `fallback`, which `Environment.source` and `EnvironmentStatus.source` carry, and the answer carries a `FlakeShell` with no `lock` and no drift. The cache key is the SHA-256 over a version tag, the system, the flake output and the text of the generated flake, which holds the nixpkgs path and the packages in their order. The entry and its profile live in `environments/<key>` beside those of ADR 0062, and a cache hit neither reads the generated flake nor runs `nix`.

**Protected files.** Before it tries any source, the daemon clears the write bits of `flake.nix` and `flake.lock` at the root of the task workspace. A symbolic link or a missing file stays as it is. git and jj record only the executable bit, so the change leaves the working copy clean. A write that opens either file then fails, and changing the mode back takes a shell command, which the user approves under ADR 0019.

## Consequences

A repository with no Nix gets a task environment from its registration alone, built from the same nixpkgs as the daemon, offline. A bump of nixpkgs in this repository's `flake.lock` changes the generated flake and so its key, and the next resolution rebuilds every fallback shell.

The fallback is not reproducible from the repository, since its packages live in the daemon's registry and its nixpkgs in the daemon package. Two daemons of different versions can build different shells for the same task. A user who needs more than a package list adds a `flake.nix` to the repository.

The protection of `flake.nix` and `flake.lock` stops a write that opens the file. It does not stop a shell command the user approved, nor a write that replaces the file by rename. Whether the edit tool of each agent opens the file or replaces it has not been checked. The lock drift of ADR 0062 still flags a changed `flake.lock`, and the sandbox tiers of M3 close the rest. An agent that creates `flake.nix` in a workspace without one moves its next resolution from the fallback to that flake. The daemon does not yet refuse that, and a later issue can decide it with the Nix MCP tools of M2.

Generated flakes, like cache entries, are never removed, so `fallback/` grows by one small directory for each distinct package list and nixpkgs.

The protocol gains `EnvironmentSource::Fallback`, `Repository.packages` and `RepositoryRegisterParams.packages`, and `just codegen` carries them into `packages/protocol`. ADR 0018 is amended to name this key for the fallback, and ADR 0062 to send a workspace with neither source to the fallback. The NixOS VM test registers a repository without Nix that names `hello`, holds the inputs of that `mkShell` in the node's store through `system.extraDependencies`, and checks the source, the clean workspace, the generated flake, `hello` on the `PATH`, the cache hit and a rebuild over an edited flake. It also checks the modes of `flake.nix` and `flake.lock` in the flake subtest.
