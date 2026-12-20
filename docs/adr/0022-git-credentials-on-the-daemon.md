# 0022. Git credentials on the daemon

- Status: Accepted
- Date: 2026-12-19

## Context

The daemon fetches from and pushes to the user's remotes. It needs credentials for that, and those credentials sit on a host that runs agent-generated code. Two sources are available. The user can place their own SSH key or personal access token on the daemon host. Or a GitHub App installed per tenant can mint short-lived installation tokens scoped to one repository, which the coordinator issues and the daemon consumes through a git credential helper.

The identity that pushes is separate from the identity that authored the landing. The OpenPGP signature on the commit, described in [ADR 0021](0021-signature-format-and-signers.md), is what attributes the landing to a person. The pusher can therefore be an App without weakening attribution.

## Decision

Both sources are supported, and the GitHub App becomes the default once it exists.

M1 supports only the user's own SSH key or token on the daemon host, which covers the maintainer's own machines. The GitHub App arrives in M2 together with OIDC, as described in [ADR 0011](0011-identity-and-authentication.md). Under the App, the coordinator mints an installation token scoped to the task's repository, and the daemon receives it through a credential helper for the duration of a fetch or push. Token material is never written into a worktree, and the agent process never sees it.

Where a repository uses rulesets, the pushing identity is listed as a bypass actor, or the ruleset omits the pull request requirement, as [ADR 0020](0020-landing-flow.md) requires.

## Consequences

In M1 a long-lived credential sits on each daemon host, and its scope is whatever the user granted it. Multi-user and multi-tenant deployments must wait for M2 before they can avoid that. Once the App exists, a compromised daemon can only misuse tokens for repositories it is currently working on, and only until they expire.
