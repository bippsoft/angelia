# 0057. Task workspaces

- Status: Accepted
- Date: 2026-12-24

## Context

[ADR 0017](0017-jj-default-version-control.md) gives each task a workspace made with `jj workspace add --colocate` in a jj repository and with `git worktree` in a git repository, and it keeps intermediate commits unsigned through `signing.behavior = "drop"`. [ADR 0020](0020-landing-flow.md) adds `commit.gpgsign=false` in the workspace. [ADR 0055](0055-repository-registration-and-version-control-detection.md) registers repositories on the daemon and records whether each uses jj or git. [ADR 0054](0054-tasks-and-their-lifecycle.md) has the daemon make a workspace under the task's id and report its path on the task. Issue #31 creates and removes these workspaces. Issue #41 diffs a workspace against the task base, and issues #32 and #33 build the environment inside it, so the base and the path must be known after the daemon restarts.

The pinned `jj` 0.48.0 and `git` 2.56.1 behave as follows, as running them shows.

- Without `-r`, `jj workspace add` starts the new working-copy commit on `heads(::@ & immutable())`. In a repository with no trunk that is the root commit.
- `jj workspace add` refuses `--ignore-working-copy`, so it snapshots the working copy at the repository root. It writes the first working-copy commit of the new workspace itself, under the user's signing configuration.
- `jj config set --workspace` writes a file below `$HOME/.config/jj/workspaces`, and the setting applies only in that workspace.
- `jj workspace forget` removes the git worktree of a colocated workspace and leaves its files. The forgotten working-copy commit stays visible in the repository.
- `git config --worktree` needs `extensions.worktreeConfig` in the shared configuration. The extension takes effect at repository format version 0 as well. A value in the worktree's `config.worktree` overrides the user's global one.
- `git worktree remove` refuses a worktree with modified or untracked files unless it is given `--force`.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Methods.** A client calls two requests on the daemon, in the direction `client_to_daemon`. `workspace/create` takes a `task` and a registered `repository` and returns a `Workspace`. `workspace/remove` takes a `task` and an optional `force` and returns whether a workspace was `removed`. A `Workspace` has its `task`, its `repository`, the `vcs` it was made with, its absolute `path` and its `base`, the full hexadecimal id of the git commit it started from. Neither method concerns a thread, so their envelopes leave out `routing.thread`.

**Location and names.** Every workspace lives at `workspaces/<task>` in the daemon's state directory. That is a directory the NixOS unit can write, it keeps the user's own directories free of task checkouts, and it is owned by the daemon's user as git requires. The task id names the directory, the jj workspace and the git worktree, which takes its name from the directory. A task id holds only ASCII letters, digits and `-`, starts with a letter or digit, and has at most 64 characters, so it can stand in a path and on a command line as it is. The coordinator's ids are UUIDs and fit.

**Base.** A git workspace starts from `HEAD` of the repository root and is checked out with `git worktree add --detach`, so it adds no branch to the repository. A jj workspace starts from the parent of the working-copy commit at the repository root, which is the commit `HEAD` names in a colocated repository. The daemon reads that commit with `jj log -r @ --ignore-working-copy` and the template `json(self)`, and passes it to `jj workspace add` with `-r`. A repository without a commit is refused, and so is a jj working-copy commit with several parents, since neither names one base. A jj commit id in a colocated repository is its git commit id, so the base means the same in both systems.

**Signing.** `jj workspace add` runs with `--config signing.behavior=drop`, since it writes the first commit before the workspace has a configuration. The daemon then sets `signing.behavior = "drop"` with `jj config set --workspace`. In both systems it enables `extensions.worktreeConfig` in the repository and sets `commit.gpgsign = false` with `git config --worktree`, so an agent that runs `git commit` in a jj workspace also commits unsigned. The repository root keeps the user's own settings.

**Repeats.** A `workspace/create` for a task that already has its workspace in the same repository returns that workspace, so a client can repeat a request that ended with -32001 under [ADR 0051](0051-routing-between-clients-and-daemons.md). A task has at most one workspace, and a request that names another repository for it is refused. A `workspace/remove` for a task without a workspace returns `removed: false`.

**Removal.** A workspace holds changes when it differs from its base. In jj that is a non-empty commit in `<base>..@`, and reading it snapshots the working copy. In git that is any modified or untracked file in `git status --porcelain`, or a `HEAD` other than the base. Without `force` the daemon refuses a workspace that holds changes. With `force`, or without changes, a jj workspace is forgotten with `jj workspace forget`, its directory is deleted and its workspace configuration file goes too. The snapshot keeps the agent's files in a visible jj commit, so a forced removal loses nothing in jj. A git workspace is removed with `git worktree remove --force`, which discards uncommitted files and leaves commits after the base reachable only from a branch the agent made.

**State.** The records live in `workspaces.json` in the state directory, mode 0600, and the whole file is replaced by one rename on each change, as `repositories.json` is. A record is written after its workspace exists and is dropped after its workspace is gone. A creation that fails after its command made the directory removes what it made, so a repeated request starts afresh. One lock covers every creation and removal, so two requests for one task cannot both make a workspace.

**Errors.** A refused creation or removal is the new `error_code::WORKSPACE_REFUSED`, -32005, and its message names the cause. A failing `jj` or `git` command is refused the same way, with the command's error. A task id outside the rule above and an unknown repository are invalid params, -32602, and a failure to write the records is an internal error, -32603. A checkout, a snapshot and a removal each have 10 minutes, since each touches every file of the tree, and the other commands keep the 30 seconds of ADR 0055.

## Consequences

Issue #41 reads the base from `workspaces.json` and diffs the workspace against it, and the landing of ADR 0020 squashes onto the target tip whatever the base was. Issues #32 and #33 resolve the environment in the workspace path. A client records that path on the task with `task/update`, and the NixOS VM test of [ADR 0036](0036-nixos-modules.md) creates and removes workspaces through the coordinator.

The daemon changes two things outside the workspace. It enables `extensions.worktreeConfig` in the user's repository, and creating a jj workspace snapshots the working copy at the repository root, as any jj command there does. A user who rewrites the base in the root workspace leaves the task's jj workspace stale, and its removal then needs `force`.

A crash between making a workspace and writing its record leaves a directory that no record names. A later creation for the task refuses it with its path, and the user removes it with `jj workspace forget` or `git worktree remove`. A repository registered again under another version control keeps its earlier workspaces, which removal handles with the version control they were made with.

The daemon does not yet create a workspace on its own when a task is created, and no workspace is removed when a task is archived. Both follow once the coordinator forwards tasks to the daemon under ADR 0054, and removal on archive makes the move to `archived` durable as ADR 0054 foresees.

The protocol gains `Workspace`, `WorkspaceCreateParams`, `WorkspaceRemoveParams`, `WorkspaceRemoveResult` and `error_code::WORKSPACE_REFUSED`. `just codegen` carries them into `packages/protocol`, and `packages/client` gains `errorCode.workspaceRefused`.
