# 0063. Workspace diffs

- Status: Accepted
- Date: 2026-12-26
- Amended: 2026-12-27, landing commits the `tree` of the approved diff under ADR 0067

## Context

[ADR 0057](0057-task-workspaces.md) records the base of each task workspace in `workspaces.json` and leaves the diff against it to issue #41. The landing of [ADR 0020](0020-landing-flow.md) squashes or rebases the task's changes onto the target tip, and issue #45 builds that commit with `gix`. The signed commit is only as good as the review behind it, so the diff a reviewer reads has to be the tree that lands. [ADR 0049](0049-diff-viewer-library.md) renders diffs with `react-diff-view` from the path, change kind, new path and hunks of a `FileChange`. The Review view of [ADR 0059](0059-interface-design.md) groups files by folder, shows added and removed lines for each file, and totals them against the task base. The coordinator refuses a WebSocket message over 16 MiB, its `MAX_MESSAGE_BYTES`.

The pinned `jj` 0.48.0 and `git` 2.56.1 behave as follows, as running them shows.

- `jj log -r @` without `--ignore-working-copy` snapshots the working copy first. In a colocated workspace the id of `@` is a git commit, and `git rev-parse <id>^{tree}` names its tree. The template keyword `conflict` is true for a commit with unresolved conflicts.
- `git add --all` with `GIT_INDEX_FILE` naming a copy of a worktree's index, followed by `git write-tree`, writes the tree of every file that is not ignored. The worktree's own index and `git status` stay as they were.
- `git diff-tree` reads no external diff driver or textconv filter unless asked. With `-w` or `-b` it leaves a file whose changes are all whitespace out of `--numstat` and `-p`, while `--raw` still lists it. A rename and a change of mode alone appear in `--numstat` with zero counts. A binary file has `-` for both counts and a `Binary files` line instead of hunks. A change of type, such as a file that becomes a symbolic link, prints two parts under one `diff --git` line.
- Under `core.quotePath=false`, a `diff --git` line quotes a path that holds a control character, `"` or `\`, with C escapes.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Method.** A client calls `workspace/diff` on the daemon, in the direction `client_to_daemon`, with a `task` and optional `tree`, `offset`, `limit` and `whitespace`. The result is a `WorkspaceDiff`, one page of the diff of the task's workspace against its base. It names the `task`, the `base`, the `tree` it compared, the number of changed `files`, the lines `added` and `removed` across all of them, the `changes` of the page and the `offset` of the `next` page, which the last page leaves out. Each `WorkspaceFileChange` has the `path`, `change`, `new_path` and `diff` of a `FileChange`, so the client builds the input of `parseDiff` as ADR 0049 describes. It adds the file's `added` and `removed` lines and the markers `binary`, `whitespace_only` and `omitted`.

**Tree.** The daemon first writes the workspace into the git tree that landing commits. In jj that is the tree of `@` after a snapshot. In git it runs `git add --all` against a copy of the worktree's index, named `<index>.angelia-<uuid>` beside it, and `git write-tree`, and then deletes the copy. The copy keeps the index file's mtime, since git hashes an entry whose file is not older than the index file and trusts the stat data of every other entry, so a fresh mtime would hide a same-size edit made in the tick the index was written. The agent's index and files are not touched. Ignored files stay out of the tree, and so do new files that jj leaves untracked for exceeding `snapshot.max-new-file-size`, as they would stay out of a landing. A jj working copy with unresolved conflicts is refused, since landing cannot commit it either.

**Listing.** Both systems diff the base against the tree with `git diff-tree -r`, so one parser serves jj and git. The files come from `--raw -z`, sorted by path, with renames found by `-M` at its default similarity. A rename is an `update` with a `new_path`, and a change of type is an `update`. Copies are not detected, so a copy is an `add`. The counts come from `--numstat -z`, and a binary file has `binary` set and no lines.

**Whitespace.** `whitespace` is `show` by default, `ignore_amount` for `-b` or `ignore_all` for `-w`, and it applies to both the hunks and the counts. A file that the option empties keeps its place in the list with no hunks. `whitespace_only` is set on an updated file whose content changed and of which `-w` leaves no line, whatever the option, so a client can mark such files in every mode.

**Hunks.** Only the files of the page are diffed with `-p --unified=3`, given as literal paths. Renames go through one pass with `-M` and every other file through one with `--no-renames`, so a page pairs the same paths as the full listing. Each part of the output is matched to its file by its `diff --git` line, since a whitespace option drops files from the output. A file's `diff` starts at its first hunk header, as ADR 0049 expects, and is empty for a binary file and for a change without hunks.

**Paging.** A page starts at `offset` in the sorted list and holds at most `limit` files, 100 when it is left out and between 1 and 200 otherwise. It also ends before the file that would take it past 200,000 changed lines or past 8 MiB of diffs encoded as JSON strings, and it always holds at least one file. A file over either bound alone has `omitted` set and keeps its counts without a diff. 8 MiB leaves the rest of the 16 MiB message for paths and the envelope. A client passes the `tree` of the first page with every later one, so the pages of one review describe one tree while the agent keeps working. The daemon accepts a `tree` only as the full hexadecimal id of a tree in the workspace's repository.

**Text.** A changed path that is not UTF-8 refuses the whole diff, because the protocol carries paths as text and a reviewer cannot approve a file they cannot see. File contents that are not UTF-8 are decoded with replacement characters, which changes what the reviewer reads but not the tree that lands.

**Errors.** A task without a workspace, a workspace missing from its path, a conflicted jj working copy, a path that is not UTF-8 and a failing `jj` or `git` command are refused with `error_code::WORKSPACE_REFUSED`, -32005. A task id outside the rule of ADR 0057 and an unknown or malformed `tree` are invalid params, -32602. A diff holds the workspace lock of ADR 0057 only to read the record, so it never waits for a checkout. Snapshots and diffs keep the 10 minute limit that ADR 0057 gives commands that touch the whole tree.

## Consequences

The review view of #60 requests pages until `next` is absent, groups `changes` by folder and shows each file's counts beside the totals. To see the agent's later work it requests a first page again without `tree`. The batched comments of #42 anchor to the paths and lines of these hunks.

Landing builds its commit from the `tree` of the approved diff instead of taking a fresh snapshot, so a change the agent makes after the review does not land unseen, as [ADR 0067](0067-landing-commit.md) decides. The snapshot of a git workspace also gives #129 the tree of the agent's uncommitted and untracked files.

Each snapshot of a git workspace writes blobs and trees into the repository's object store that no ref reaches until landing, and `git gc` prunes them once they expire. A jj snapshot writes a working-copy commit, as every jj command in the workspace does. The copy of the index is removed after each request, and one left by a crash goes with the worktree's git directory when the workspace is removed.

Every page lists the whole diff again before it diffs its own files, so a page costs time in proportion to the size of the whole change. An omitted file cannot be read in the review view yet. A request for one file's hunks in parts can follow when #60 needs it, and context beyond the hunks still needs the file from the daemon, as ADR 0049 notes.

The protocol carries no file modes. A change of mode alone, such as a script made executable, appears as an `update` with no hunks and zero counts. A later optional member can carry the old and new mode.

The protocol gains `workspace/diff`, `WorkspaceDiffParams`, `Whitespace`, `WorkspaceDiff` and `WorkspaceFileChange`, and `just codegen` carries them into `packages/protocol`. No error code is added.
