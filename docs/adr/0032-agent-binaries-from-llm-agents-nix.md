# 0032. Agent binaries from llm-agents.nix

- Status: Accepted
- Date: 2026-12-22

## Context

[ADR 0015](0015-claude-code-integration.md) and [ADR 0016](0016-codex-integration.md) pin `claude` and `codex` through Nix, and [ADR 0017](0017-jj-default-version-control.md) pins `jj` and `git`. The locked nixpkgs carries `claude-code` 2.1.347 and `codex` 0.177.4. Its maintainers update them on their own schedule, and Hydra does not build `claude-code` since it is unfree.

`numtide/llm-agents.nix` packages both, updates them daily and builds every package for `x86_64-linux`, `aarch64-linux` and `aarch64-darwin` into `cache.numtide.com`. Its README recommends consuming the flake's `packages` without overriding its nixpkgs, since the cache only holds builds against its own pin. It licenses `claude-code` as nixpkgs' `unfree` with `free = true`, so the package evaluates without `allowUnfree` while `meta.license.shortName` still reads `unfree`. It builds `codex` from source under Apache-2.0 with one patch, which makes the `codex` daemon run from the store instead of copying itself into `~/.codex`.

ADR 0015 relies on Anthropic's terms for the unmodified `claude` binary. On darwin `llm-agents.nix` installs the release unchanged, and it keeps Anthropic's Developer ID signature. On Linux neither source runs the release byte for byte. nixpkgs rewrites the ELF interpreter and run path with `autoPatchelfHook`. `llm-agents.nix` uses `wrapBuddy`, which writes a loader stub over the entry point and clears `PT_INTERP`, which changes 395 bytes of the 2.1.356 `linux-arm64` binary. The release asks for `/lib/ld-linux-aarch64.so.1` or `/lib64/ld-linux-x86-64.so.2` and links only glibc.

## Decision

`claude` and `codex` come from the `llm-agents` flake input, consumed as `packages.<system>` without `follows`. `jj` and `git` stay in nixpkgs.

On darwin the daemon runs the `llm-agents` `claude-code` package. On Linux it runs Anthropic's release file unpatched. That file is the fixed-output `src` of the `llm-agents` package, fetched from Anthropic's release bucket and pinned to the checksum in Anthropic's manifest. It is copied into the store without fixup and run through a `buildFHSEnv` wrapper, whose bubblewrap root provides the glibc loader at the path the binary expects. The wrapper saves the caller's environment before bubblewrap starts and restores it in full before `claude` runs, so the `/etc/profile` of the FHS root does not leak into the task environment of [ADR 0018](0018-task-environments.md). It then sets the same variables as the `llm-agents` wrapper, which include `DISABLE_AUTOUPDATER`, and puts `bubblewrap` and `socat` on `PATH` for the sandbox of `claude` itself.

`nix/agents.nix` names each tool, its package and its version floor in one place. It exposes them joined as `packages.daemon-tools`, whose `tools` and `versions` attributes give each package and version by name. The daemon takes `gitMinimal`, and the devShell takes full `git` and the same `jj` through the `devShell` attribute, with the same floors. Evaluation fails when a locked version is below its floor. `checks.daemon-tools` runs each binary's `--version` in the sandbox and fails when a binary is missing, reports a version other than its package's, or reports one below its floor. On Linux it also hashes the binary the wrapper runs and fails unless it equals the manifest checksum.

CI adds `cache.numtide.com` as a substituter with its published key. The project's Cachix cache excludes every path named `claude*` and `angelia-daemon-tools`, which covers each path whose closure holds the unfree binary, so the project does not redistribute it.

## Consequences

A bump of `claude` or `codex` is `nix flake update llm-agents`, which moves the version, the release URL and the checksum together on both platforms. A bump of `jj` or `git` is `nix flake update nixpkgs`. Each is one `flake.lock` change. The floors for `claude` and `codex` start at the first locked versions, so a lock change cannot move them backwards.

`buildFHSEnv` runs `claude` under bubblewrap, which needs unprivileged user namespaces on the daemon host. Ubuntu 24.04 restricts them through AppArmor by default, and hardened kernels can turn them off. The bubblewrap and seatbelt tiers of M3 run agents in their own sandbox, so they must account for this wrapper, either by nesting it inside the tier or by providing the loader in the tier's own root. CI turns the AppArmor restriction off on its Ubuntu runners before `nix flake check`, since `checks.daemon-tools` runs the wrapper.

The flake evaluates a second nixpkgs, and CI trusts numtide's signing key for the paths it substitutes. Filtering the `llm-agents` package set by platform evaluates every package in it, and one of them fetches its upstream source during evaluation. Distribution of the unfree binary through installers and a per-coordinator binary cache is decided under [ADR 0027](0027-installer-tiers.md) and M2.
