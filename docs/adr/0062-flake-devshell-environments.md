# 0062. Flake devShell environments

- Status: Accepted
- Date: 2026-12-26
- Amended: 2026-12-27, a workspace with neither source gets the generated fallback of ADR 0066

## Context

[ADR 0018](0018-task-environments.md) builds the task environment from the project flake's `devShells.default`, or from a shell named in project configuration, with `nix print-dev-env`, cached by the lock file hash and ready before the agent starts. [ADR 0061](0061-envrc-approval-and-loading.md) resolves the first source, an approved `.envrc`, through `environment/resolve`, and leaves the flake shell to issue #33 behind the same method. Its `Environment` names the source and the variables set and unset, and its `ResolvedEnvironment` is the change to the daemon's own environment that the agent launcher applies. No record says where project configuration lives, what the cache key holds besides the lock, or how a client learns of build progress and failures. [ADR 0057](0057-task-workspaces.md) puts each workspace at `workspaces/<task>` in the daemon's state directory and records its base. [ADR 0059](0059-interface-design.md) draws an environment view that shows the source, the state, whether the build was a cache hit, how long it took, drift in `flake.lock` since the task base and the last lines of a failed build.

Running Lix 2.95 shows the following.

- `nix print-dev-env` refuses a derivation whose builder is not `bash`.
- `--json` prints `variables` and `bashFunctions`. Each variable has a `type`, which is `exported`, `var`, `array` or `associative`, and a `value`. The exported variables include the build sandbox's `HOME`, `TMPDIR`, `NIX_BUILD_TOP` and `TERM`, and `PATH` is `/path-not-set` when no input adds to it.
- Without `--no-write-lock-file`, a flake with inputs and no lock file gets a `flake.lock` written beside it.
- `--profile` records the built shell in a profile, which makes it a garbage collector root.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Project configuration.** Project configuration is per registered repository and lives in the daemon's registry under [ADR 0055](0055-repository-registration-and-version-control-detection.md). Its first member is `shell`, the devShell name that replaces `default`. `repository/register` takes it, `Repository` carries it, and a registration replaces it, so registering without it returns to `default`. A name starts with a letter or `_` and holds only ASCII letters, digits, `_`, `-` and `'`, so it stands in a flake output path without quoting. Any other name is invalid params, -32602.

**Source order.** The daemon tries the flake when the `.envrc` source of ADR 0061 does not apply, which is when the workspace has no `.envrc`. A workspace with `flake.nix` at its root uses the flake. A workspace with neither gets the generated fallback flake of [ADR 0066](0066-generated-fallback-flakes.md), unless it has `devenv.nix`, which is refused until M2.

**Methods.** The flake shell is resolved by `environment/resolve` of ADR 0061, which gains an optional `rebuild` param. `EnvironmentSource` gains `flake`. `Environment` gains an optional `flake` member, a `FlakeShell` with the flake output as `shell`, the SHA-256 of `flake.lock` as `lock`, `lock_drift`, `cache_hit` and `build_ms`, which is what the environment view of ADR 0059 shows. `environment/status` is a new notification in the direction `daemon_to_client`. The daemon sends it while the shell builds and once more when the build is ready or has failed, and that last one goes out before the answer to the request. It carries an `EnvironmentStatus` with the `task`, the `source`, the `state` of `building`, `ready` or `failed`, the flake output as `shell`, up to 40 lines of the build as `log`, and an `error` once failed. The daemon sends it under the routing of the request without `client` and `request`, so the coordinator passes it to every client of the tenant under [ADR 0051](0051-routing-between-clients-and-daemons.md), and no thread is involved. A failed build is refused with `error_code::ENVIRONMENT_REFUSED`, -32007, whose `data` is that `EnvironmentStatus` in the `failed` state, so the client that asked gets the last lines with the refusal.

**Build.** The daemon runs `nix --extra-experimental-features 'nix-command flakes' print-dev-env --json --no-write-lock-file --print-build-logs` on `<workspace>#devShells.<system>.<shell>`. The system comes from the daemon's own build, such as `x86_64-linux` or `aarch64-darwin`. `--no-write-lock-file` keeps the daemon from writing `flake.lock` into a workspace. The daemon reads the standard error line by line, keeps the last 40 lines and sends `environment/status` at most once a second. A build has one hour. The NixOS unit puts `nix.package` on its `PATH`, while the nix-darwin and Home Manager daemons inherit the user's `PATH`.

**Cache key.** A workspace whose `flake.lock` git tracks is cached. The key is the SHA-256 over the system, the flake output and, for `flake.lock` and every `.nix` file git tracks in the workspace, the path and the SHA-256 of its content on disk. A change to `flake.nix` alone, or to a `.nix` file it imports, therefore rebuilds the shell, while an untracked file keeps the key since a flake in git does not see it. A workspace without a tracked `flake.lock` builds every time, since its inputs are not pinned. `rebuild` builds again whatever the cache holds. One lock per key keeps two tasks from building the same shell at once.

**Cache entry.** The entry lives in `environments/<key>.json` in the state directory, mode 0600, and holds the flake output, the build time and the variables. The build passes `--profile environments/<key>`, so the shell stays a garbage collector root. A cache hit needs both the entry and a profile that still resolves, and it runs no `nix` at all.

**Drift.** `lock_drift` compares `flake.lock` in the workspace with `flake.lock` at the task base through `git show`, ignoring whitespace at either end. A lock file added or removed since the base is drift.

**Variables.** The daemon keeps the exported variables with string values. It drops `HOME`, `NIX_BUILD_TOP`, `NIX_LOG_FD`, `TEMP`, `TEMPDIR`, `TERM`, `TMP` and `TMPDIR`, which describe the build sandbox, and a `PATH` of `/path-not-set`. The cache holds these variables. On each resolution the daemon puts the shell's `PATH` before its own, as `nix develop` does, and the `ResolvedEnvironment` of ADR 0061 sets the result and unsets nothing.

## Consequences

ADR 0018 is amended to name this key in place of the lock file hash alone. A devShell that reads a file other than `flake.lock` and `.nix` files, such as `rust-toolchain.toml`, keeps a stale cache entry after that file changes, and a client sends `rebuild` to refresh it. Cache entries and their profiles are never removed, so the state directory and the store grow with each distinct shell until a later issue adds expiry.

The variables leave out `shellHook`, functions and arrays, so an agent does not see what a shell hook would have set. Issue #35 decides whether the launcher runs the hook in `bash`, which ADR 0018 needs for the agent's environment to match the user's `nix develop`. An `.envrc` with `use flake` reaches the same flake through direnv under ADR 0061 and is not cached here.

A connection that is down while a build runs misses its `environment/status` notifications, and the answer to `environment/resolve` still carries the outcome. Clients other than the one that asked receive the notifications but no answer.

The NixOS VM test of [ADR 0036](0036-nixos-modules.md) builds a devShell from a fixture flake without inputs, whose builder is the store's `bash`, with the node's Nix sandbox off. It checks the progress notifications, the cache hit, the rebuild after `flake.nix` alone changes and the refusal of a failed build.

The protocol gains `EnvironmentSource::Flake`, `Environment.flake`, `FlakeShell`, `EnvironmentState`, `EnvironmentStatus`, `EnvironmentResolveParams.rebuild`, `Repository.shell` and `RepositoryRegisterParams.shell`, and `just codegen` carries them into `packages/protocol`. ADR 0061 stands as written, since this record adds a source, a member, a param and one more refusal to its method without changing what it decided.
