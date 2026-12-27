# 0061. Approval and loading of `.envrc`

- Status: Accepted
- Date: 2026-12-26

## Context

[ADR 0018](0018-task-environments.md) resolves the environment of a task before its agent starts, from an `.envrc` first and the project flake second. It allows an `.envrc` only when the hash of its content matches one the user approved for the repository, and it makes a changed `.envrc` an approval request in the UI that is never allowed automatically. It does not say where the approved hashes live, how a client learns of a request, or how the daemon makes direnv load a file in a path direnv has never seen. Issue #32 decides these, and issue #33 adds the flake shell behind the same methods.

[ADR 0057](0057-task-workspaces.md) puts every task workspace at `workspaces/<task>` in the daemon's state directory and keeps its records in `workspaces.json`, so a new task always means a new path. [ADR 0019](0019-agent-permissions-and-approval-rules.md) sends tool approvals as `approval/request` from the daemon to the clients on a thread and stores its rules in the coordinator. An environment is resolved before the agent starts, so no thread exists yet to carry a request.

The pinned `direnv` 2.38.2 behaves as follows, as running it and its help text show.

- `direnv allow <path>` approves the content the file has at that moment, for that path, and records it below `$XDG_DATA_HOME/direnv/allow`, which defaults to `~/.local/share/direnv/allow`. A file whose content changed is refused again until it is allowed again.
- `direnv deny <path>` is an alias of `direnv block` and withdraws the approval. A later `direnv allow` approves the file again.
- `direnv export json`, run in a directory, loads the nearest `.envrc` above it and prints an object whose members are the variables to set and, with `null`, the ones to remove. It prints nothing when nothing changes.
- On a refused or failing `.envrc` it exits with status 1 and still prints an object, and its message on standard error carries terminal color sequences even when standard error is not a terminal.
- When the calling environment holds `DIRENV_DIFF` and the other state variables of an earlier load, it first undoes that load, and the output then removes every variable the earlier load had set.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Methods.** A client calls two requests on the daemon, in the direction `client_to_daemon`. `environment/resolve` takes a `task` that has a workspace and returns an `Environment`, which names the task, its `source` and the sorted names of the variables it `set`s and `unset`s. The values stay on the daemon, since an `.envrc` often loads credentials. `envrc/approve` takes a `task` and the `sha256` of its `.envrc` and returns `null`. Neither method concerns a thread, so their envelopes leave out `routing.thread`. `EnvironmentSource` has the one value `envrc` in this change, and issue #33 adds the flake shell to it.

**Approval request.** An `.envrc` whose hash the repository has no approval for is refused with the new `error_code::ENVRC_UNAPPROVED`, -32006, and is not run. The `data` of the error is an `EnvrcApprovalRequest` with the `task`, the `repository`, the absolute `path`, the `sha256` and the whole `content`, so the client shows the user what they approve. A client approves by sending that `sha256` back. The daemon reads the file again and refuses the approval unless it still has that hash, so a user never approves content they were not shown. The client then calls `environment/resolve` again.

**Hash.** The hash is the SHA-256 of the bytes of the `.envrc` at the root of the workspace, as 64 lowercase hexadecimal digits. The daemon refuses an `.envrc` larger than 64 KiB or not UTF-8, so the text a request shows is the whole file that was hashed. Files the `.envrc` sources are not part of the hash, as in direnv itself.

**Storage and keys.** The daemon stores approvals in `envrc-approvals.json` in its state directory, mode 0600, beside the registry of [ADR 0055](0055-repository-registration-and-version-control-detection.md) and the workspace records of ADR 0057, and it replaces the whole file by one rename on each change. The file holds one entry per repository id, each with the list of approved hashes. The key is the repository id and not a path, so every task workspace of the repository shares the approvals while the same content in another repository needs its own. A repository registered again at the same path keeps its id and its approvals. The daemon holds them and not the coordinator, since the daemon is the one that decides whether to run the file and must decide it while the coordinator is unreachable. Every approved hash stays approved, so returning to earlier content needs no new approval.

**Loading.** For an approved `.envrc` the daemon runs `direnv allow` on the file, reads it again, and goes on only if it still has the approved hash. Otherwise it runs `direnv deny` and refuses. It then runs `direnv export json` in the workspace, with `DIRENV_DIR`, `DIRENV_FILE`, `DIRENV_DIFF` and `DIRENV_WATCHES` removed from its own environment, and refuses the result unless `DIRENV_FILE` names the `.envrc` it checked. direnv loads the file only while its content is one it allowed for that path, so a change between the check and the load is refused by direnv. The allow goes into the direnv state of the daemon's user, so that user's own shell in the same worktree loads the same environment without a second approval.

**Result.** A resolved environment is a change to the daemon's own environment, the variables to set with their values and the variables to remove. Applied to a process, it removes the four direnv state variables of the daemon, then the removed variables, then sets the others. A process started so has the environment that a shell of the same user, hooked into direnv, has in the same worktree, apart from the bookkeeping a shell keeps for itself such as `PWD` and `SHLVL`.

**Errors.** A task without a workspace, an `.envrc` too large or not UTF-8, an approval whose hash differs from the file, a failing `direnv` and a workspace with no source this daemon resolves are the new `error_code::ENVIRONMENT_REFUSED`, -32007, with a message that names the cause and carries direnv's own message without its color sequences. A failure to write the approvals is an internal error, -32603. `direnv export json` has 30 minutes, since an `.envrc` with `use flake` may build a whole devShell on its first load, and `direnv allow` and `direnv deny` have 30 seconds.

**Tools.** `daemon-tools` ships `direnv` beside `jj` and `git`, with the locked 2.38.2 as its floor, and the devShell and the nextest check take it from there. `daemon-tools.testTools` holds every tool of `daemon-tools` that is not an agent, and the module tests put it on the daemon's `PATH` in place of `daemon-tools`. A test that lists the tools itself drifts from what the module ships, so the NixOS VM test checks that `jj`, `git` and `direnv` are each on the unit's `PATH`. A daemon that cannot find `direnv` says so by name instead of reporting the bare `ENOENT` of the failed spawn.

## Consequences

An `.envrc` an agent edits stops loading until the user approves the new content, which closes the path ADR 0018 names. The protection rests on the daemon checking the hash right before direnv runs. A process that writes the file and runs `direnv allow` itself between that check and the load would get its content loaded, and in M1 an agent runs as the same user without a sandbox. No agent process runs in the workspace while its environment resolves, and the sandbox tiers of M3 keep an agent away from direnv's allow list.

The daemon writes direnv approvals for task workspace paths into its user's direnv state. They stay there after a workspace is removed, and `direnv prune` removes those whose file is gone.

The protocol gains `Environment`, `EnvironmentSource`, `EnvironmentResolveParams`, `EnvrcApprovalRequest`, `EnvrcApproveParams`, `error_code::ENVRC_UNAPPROVED` and `error_code::ENVIRONMENT_REFUSED`. `just codegen` carries them into `packages/protocol`, and `packages/client` gains `errorCode.envrcUnapproved` and `errorCode.environmentRefused`. The web client does not yet show the request.

No method lists or withdraws approvals, and no approval is written to the audit log of [ADR 0014](0014-observability-and-audit.md), since the log lives in the coordinator. Both follow once the UI shows environments beside each session. Issue #35 starts agents in the resolved environment, and issue #33 resolves the flake shell when a workspace has no `.envrc`.
