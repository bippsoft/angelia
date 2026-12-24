# 0023. Forge abstraction

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-23, pushing left to `git` under ADR 0052

## Context

The landing flow in [ADR 0020](0020-landing-flow.md) talks to a forge at several points. It pushes a task branch, opens a pull request, reads the state of required checks, and confirms that the pull request was marked merged after the fast-forward. Each forge exposes these through its own API and its own branch protection model.

GitHub is the forge the maintainer uses and the one the first users will bring. Forgejo, and Codeberg which runs it, verify signatures and accept fast-forward pushes in the same way, so the landing flow carries over with little change. GitLab differs more in its protection rules and merge request model.

## Decision

The daemon and coordinator reach forges only through a `Forge` trait, defined from the first slice. The trait covers the operations the landing flow needs from a forge API: opening and reading a pull request, reading check status, and reading the protection rules that affect a fast-forward to the target branch. Pushing a branch stays with the pinned `git` of [ADR 0020](0020-landing-flow.md), as [ADR 0052](0052-forge-trait-and-github-client.md) records.

Only GitHub is implemented in M1. Forgejo, covering Codeberg, is implemented in M6. GitLab follows later and has no milestone yet.

## Consequences

Code outside the GitHub implementation cannot assume GitHub's API shapes, which keeps a small amount of mapping in the GitHub module. The trait is shaped by one implementation until Forgejo arrives, and its surface is expected to change when the second implementation tests it. Users on other forges cannot land through Angelia until their forge is implemented.
