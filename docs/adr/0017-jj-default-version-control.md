# 0017. jj as the default version control

- Status: Accepted
- Date: 2026-12-19

## Context

Each agent task needs an isolated working copy. Agents and forges assume git, while jj separates the working copy from commits in a way that suits many parallel tasks and supports deferred signing.

jj 0.47.1 is the current release. Since 0.46.0, `jj workspace add --colocate` creates a secondary workspace that is also a git worktree, through `git worktree add --orphan`, which needs git 2.42.0 or later. In such a workspace `git` commands work. Release 0.47.0 fixed several races in colocated workspaces involving the git index and fetch. Without colocation a workspace has no `.git` directory.

`jj-lib` is labelled experimental, publishes no API stability policy, and has shipped 44 releases at 0.x on a monthly cadence.

## Decision

jj is the default for new projects, and plain git is fully supported.

For a jj repository the daemon creates each task workspace with `jj workspace add --colocate`, so agents that run `git` still see a working repository. Non-colocated jj repositories are refused, with a message explaining how to enable colocation. For a git repository the daemon creates a `git worktree` per task.

The daemon pins jj 0.47.x or later and git 2.42 or later in its Nix closure.

The daemon drives jj through the pinned `jj` CLI with `--color=never` and templates that emit JSON. It does not link `jj-lib`. This is revisited if `jj-lib` publishes a stability policy.

The daemon writes instructions into each task telling the agent which version control system the repository uses.

## Consequences

A jj upgrade is a Nix pin change and does not require code changes unless the CLI output changes. Intermediate commits in jj workspaces stay unsigned through `signing.behavior = "drop"`, and the final landed commit is built and signed as described in [ADR 0020](0020-landing-flow.md). Because colocated workspaces share the git object store, the landing flow is identical for both systems. SSH signing and a gpg shim for agents are later issues in M6.
