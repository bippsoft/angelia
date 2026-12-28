# 0020. Landing flow

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-27, squash only, onto the tree of the approved diff, built with `gix-object` under ADR 0067
- Amended: 2026-12-28, the signature verifies against the signers file before the object is written, under ADR 0076

## Context

A landed commit should show as verified for the user who approved it. Forge merge buttons cannot provide that. A squash merge on GitHub creates a commit signed with GitHub's web-flow key, and a rebase merge writes unsigned commits. The final commit therefore has to be built and signed outside the forge and pushed as a fast-forward.

`gix` 0.90.0 can build a commit object, serialize the exact signing payload, and insert a `gpgsig` header, using `gpgsig-sha256` in SHA-256 repositories. `gix` does not implement push. Colocated jj workspaces and git worktrees share the git object store, as described in [ADR 0017](0017-jj-default-version-control.md).

If `main` has a rule requiring a pull request, GitHub rejects a direct push unless the pusher is a bypass actor.

## Decision

The daemon runs the whole landing:

1. Squash the task's changes onto the current tip of the target branch, starting from the tree of the approved diff, as [ADR 0067](0067-landing-commit.md) describes.
2. Build the final commit object with `gix-object`, the object crate of `gix`.
3. Send the exact payload bytes, with a readable rendering of repository, branch, parents, tree, author, committer, message and full diff, to the signing device described in [ADR 0021](0021-signature-format-and-signers.md).
4. Insert the returned signature as the `gpgsig` header.
5. Verify the signature locally against the keys the host's operator listed, then write the object, as [ADR 0076](0076-verified-landing-by-fast-forward.md) describes.
6. Push the signed commit to `angelia/<task>` and open a pull request so CI runs.
7. When the required checks pass, push the same SHA to the target with `git push --force-with-lease=refs/heads/<target>:<expected-old>`. GitHub marks the pull request merged once its head is on the base branch.
8. In a jj repository, run `jj git import` so jj sees the landed commit.

Each signing request is bound to a nonce, tenant, repository, target ref and expected parent. A changed target tip aborts the push. Intermediate commits stay unsigned through `commit.gpgsign=false` and `signing.behavior = "drop"` in the workspace.

The repository ruleset either lists the pusher as a bypass actor, or requires signed commits, linear history and status checks without requiring a pull request. The setup documentation ships a ruleset template.

## Consequences

The signed bytes are produced in one place under Angelia's control, whatever version control the user chose. Pushing shells out to the pinned `git`. Pull requests on GitHub carry review and CI but are never merged through the button.
