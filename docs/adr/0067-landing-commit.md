# 0067. Landing commit

- Status: Accepted
- Date: 2026-12-27

## Context

[ADR 0020](0020-landing-flow.md) has the daemon squash or rebase the task's changes onto the tip of the target branch and build the final commit with `gix`. [ADR 0021](0021-signature-format-and-signers.md) has the client parse the raw payload and hand exactly those bytes to the signer. [ADR 0063](0063-workspace-diffs.md) makes the diff a reviewer reads a git tree, and its consequences leave open whether landing commits that tree or takes a fresh snapshot. Issue #45 builds the commit and exposes its payload. Issue #46 relays the signing request bound to the expected parent, and issue #47 inserts the signature, verifies it and pushes.

The pinned `git` 2.56.1 behaves as follows, as running it shows.

- `git commit-tree` writes a commit as its `tree`, `parent`, `author` and `committer` lines, a blank line and the message, with no `encoding` line for UTF-8.
- `git verify-commit` hands the signature program the commit without its signature header as the signed data. It reads the signature from `gpgsig` in a SHA-1 repository and from `gpgsig-sha256` in a SHA-256 one. Each line of the armor after the first continues the header with a leading space, and a blank line becomes a line holding one space.
- `git read-tree -i -m --aggressive` given a base and two trees, with `GIT_INDEX_FILE` naming a file that does not exist yet, resolves each path that one side changed, that both sides changed alike, or that one side deleted while the other kept it. It leaves every other path unmerged in stages 1 to 3 without merging file content, and `git write-tree` then fails. The worktree's own index stays as it was.

`gix` 0.91.0 is the current release. Its commits are the `Commit` of `gix-object` 0.67.0, which serializes a commit with its extra headers in order and has features for SHA-1, SHA-256, serde and signing through an external program. `gix` itself adds the object database, references, configuration and, among its default features, network transports. `gix-hashtable` 0.19, which `gix-object` needs, locks with `parking_lot` 0.13, while `futures-intrusive` under `sqlx-core` 0.9 and `prodash` under `gix-utils` lock with 0.12.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Squash.** A landing is one commit whose one parent is the tip of the target branch. The agent's intermediate commits do not land. Rebasing them would need a signature for each, and the review covers the whole diff rather than each commit.

**Tree.** The commit starts from the `tree` of the approved diff, which the caller passes, and the daemon takes no fresh snapshot. A change the agent makes after the review does not land unseen. When the tip is still the base, the approved tree lands as it is.

When the target moved, the daemon runs `git read-tree -i -m --aggressive` with the base, the tip and the approved tree into a scratch index named `<index>.angelia-landing-<uuid>` beside the worktree's index, and `git write-tree`, and deletes the scratch index. Each path the task changed then holds what the approved tree holds, and each other path holds what the tip holds. A path both sides changed differently refuses the landing with `error_code::WORKSPACE_REFUSED`, and the message names the paths. A file that stands where the other side made a directory refuses it the same way. No file content is merged, since a merged file is one the reviewer did not read. The workspace has to move onto the tip and be reviewed again.

After writing the tree the daemon checks with `git diff-tree` that it differs from the approved tree only outside the paths the task changed, and from the tip only inside them. The commit therefore introduces the reviewed changes on top of the tip and nothing else, so the full diff the signer sees under ADR 0020 is the one the reviewer read. The one exception is a path both sides changed alike, which the tip already holds and the commit leaves alone.

**Commit.** `gix-object` serializes the commit from the tree, the parent, the author, the committer and the message, with no `encoding` header and no other header. The caller passes the author and the committer each as a name, an email, seconds since the Unix epoch and an offset east of UTC in seconds, and the message byte for byte. The daemon reads neither the clock nor the user's git configuration, so the same inputs give the same bytes. A name or an email that cannot stand in a header refuses the landing.

**Crates.** The daemon depends on `gix-object`, `gix-hash`, `gix-actor` and `gix-date`, the crates `gix` builds commits with, instead of `gix` itself. Landing needs only serialization, and the pinned `git` reads trees and writes the index as it does everywhere else in the daemon. Without default features, and with `sha1` and `sha256` on `gix-object` and `gix-hash`, they bring no network code and hash SHA-256 with the `sha2` 0.11 already in the graph. `deny.toml` skips `parking_lot` 0.12, `parking_lot_core` 0.9, `lock_api` 0.4 and `redox_syscall` 0.5 until `sqlx-core` and `prodash` move.

**Payload and signature.** The payload is the serialized commit without a signature header. `git rev-parse --show-object-format` picks the header, `gpgsig` for `sha1` and `gpgsig-sha256` for `sha256`. The signed commit is the same commit with the armored signature as that header after the `committer` line, and one final newline of the signature is dropped. An empty signature and one holding a carriage return are refused.

**Inputs.** The `tree` has to be the full id of a tree in the workspace's repository and the `parent` the full id of a commit there, or the landing fails as invalid params, -32602, through the new `WorkspaceError::Commit`. The task needs its workspace at its path, as a diff does.

## Consequences

No protocol method carries a landing yet. Issue #46 puts the payload into its signing request and binds the request to the parent, and issue #47 writes the signed commit, verifies it and pushes it. The daemon never writes the unsigned commit into the object store.

The parent is an input, so the caller reads the target tip, after a fetch in #47. A tip that moves after the payload was built changes no bytes, and the push of ADR 0020 refuses it.

A target that moved on a path the task changed forces another review after the workspace moves onto the tip. No request moves a workspace onto a new base yet.

A landed tree built on a moved target goes into the object store, and `git gc` prunes it once it expires if the landing never happens. A scratch index left by a crash goes with the worktree's git directory when the workspace is removed, as the index copy of ADR 0063 does.

ADR 0020 is amended to squash only and to build the commit with `gix-object`, and ADR 0063 is amended to record that landing commits the approved tree.
