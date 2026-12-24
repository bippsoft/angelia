# 0055. Repository registration and version control detection

- Status: Accepted
- Date: 2026-12-24
- Amended: 2026-12-24, a NixOS daemon run as a developer user registers repositories in that user's home under ADR 0036

## Context

[ADR 0017](0017-jj-default-version-control.md) makes jj the default and supports plain git. It refuses a jj repository that is not colocated with git, with a message explaining how to enable colocation, and it pins jj 0.47 or later and git 2.42 or later. [ADR 0008](0008-wire-protocol.md) makes the daemon the source of truth for workspace state, which covers repositories. Issue #30 has the daemon register repositories on its host and report their state to the coordinator, and issue #31 then creates task workspaces in a registered repository.

[ADR 0051](0051-routing-between-clients-and-daemons.md) routes a client request to a daemon by its `routing.kind`, and the daemon answered every such request with method not found. The coordinator answers a kind it does not know with method not found itself, so a new method needs a binding in `angelia_protocol::method`. Issue #28 adds task storage to the coordinator in the same wave of work.

The pinned `jj` 0.48.0 prints the git directory a repository uses with `jj git root`. It prints `.git` at the workspace root when the repository is colocated, and `.jj/repo/store/git` otherwise. `jj git colocation status` reports the same fact as prose meant for people. `jj git colocation enable` turns a repository into a colocated one. `git rev-parse --show-toplevel --git-common-dir` prints the root of the working tree and the git directory shared by its worktrees, and it searches parent directories for both. These facts come from running the pinned binaries and from their help text. No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Methods.** A client calls two requests on the daemon, in the direction `client_to_daemon`. `repository/register` takes the absolute `path` of a repository root on the daemon host and returns a `Repository`. `repository/list` takes no params and returns every registered repository in the order registered. A `Repository` has an `id`, the `path` with symbolic links resolved, and a `vcs` of `jj` or `git`. `jj` always means a jj repository colocated with git, so `git` works in it as well. Neither method concerns a thread, so their envelopes leave out `routing.thread`.

**Detection.** The daemon resolves the path and looks for `.jj` at its root.

1. With `.jj`, the repository is jj. It is colocated when `git` run at the root names that root as its working tree and the same git directory that `jj git root` prints. The comparison reads only paths, so no prose from `jj` is parsed.
2. Without `.jj`, the repository is git when `git` names the path itself as the working tree root.
3. A path inside a repository is refused with the root to register instead, and a path with neither is refused.

`jj` runs with `--color=never`, `--no-pager` and `--ignore-working-copy`, so detection never snapshots the user's working copy.

**Tool floors.** Each registration first runs `git --version`, and for a jj repository `jj --version` too. The daemon reads the first word that starts with a digit and compares its major and minor numbers with 2.42 and 0.47. A tool that is older or missing refuses the registration with a message that names the version found and the floor. The daemon checks at registration and not only at startup, because a daemon outside Nix can find another `jj` on `PATH` after an upgrade.

**Refusals.** A refused registration is the new `error_code::REPOSITORY_REFUSED`, -32002. Its `data` is a `RepositoryRefusedData`, whose optional `command` is a shell command that fixes the refusal. For a jj repository without colocation the message and the command are `jj -R <path> git colocation enable`, with the path quoted for a POSIX shell when it needs quoting. A relative path is invalid params, -32602, and a failure to write the registry is an internal error, -32603.

**State.** The registry lives on the daemon in `repositories.json` in its state directory, mode 0600, and the whole file is replaced by one rename on each change, as the token files of [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) are. Each id is `re-` followed by a UUID v7. Registering a path that is already registered keeps its id and records the version control detected now. The coordinator stores no repositories. It learns of them from the answers it routes, which is how this decision reports repository state to the coordinator. Task storage under issue #28 can record the daemon and repository id a task names, without a repository table of its own.

**Concurrency.** The daemon answers each routed request in a task of its own on the connection that carried it, so a slow `jj` or `git` holds up neither the pings of [ADR 0047](0047-daemon-dial-out-and-reconnect.md) nor other requests. Each command has 30 seconds to finish. An answer still running when its connection ends is dropped, since the coordinator has already answered that request with -32001. ADR 0051 is amended so that the daemon answers method not found only for the methods it does not handle.

## Consequences

A client can register a repository and list the repositories of a daemon through the coordinator, and the NixOS VM test of [ADR 0036](0036-nixos-modules.md) does both. The registry outlives a restart of the daemon. Issue #31 creates workspaces in a registered repository and reads its `vcs` from the registry.

git refuses a repository owned by another user unless `safe.directory` allows it, so a registered repository belongs to the user the daemon runs as. The dedicated NixOS user has no home under `/home` and its unit sets `ProtectHome`, so its repositories sit where the unit can read, such as below the state directory. With `developerUser` set, [ADR 0036](0036-nixos-modules.md) runs the NixOS daemon as that user with the user's home bound into the unit, so the daemon registers the repositories that user owns there. The nix-darwin and Home Manager daemons of [ADR 0041](0041-nix-darwin-and-home-manager-modules.md) already run as the user. Other homes stay hidden from the NixOS unit in both cases. The task environments of [ADR 0018](0018-task-environments.md) can still settle where repositories live.

A repository is detected once, at registration. A repository whose colocation is disabled later keeps `jj` in the registry until it is registered again, and workspace creation under issue #31 fails on it. No method removes a repository yet.

Another client of the tenant learns of a registration only when it lists again, since the daemon sends no notification. A later v1 build can add one under the rule on unknown kinds of ADR 0008.

The protocol gains `RepositoryId`, `Repository`, `Vcs`, `RepositoryRegisterParams`, `RepositoryListParams`, `RepositoryListResult`, `RepositoryRefusedData` and `error_code::REPOSITORY_REFUSED`. `just codegen` carries them into `packages/protocol`, and `packages/client` gains `errorCode.repositoryRefused`. The nextest check runs the `jj` and `git` of `daemon-tools`, so the daemon's tests create real repositories.
