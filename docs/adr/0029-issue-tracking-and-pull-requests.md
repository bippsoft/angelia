# 0029. Issue tracking and pull requests

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia is built by the maintainer together with coding agents. Agents work best on issues with a narrow scope and criteria they can verify. Issues written months ahead of their milestone often go stale before anyone picks them up.

## Decision

Work is tracked in GitHub Issues on `bippsoft/angelia`.

- **Milestones.** One GitHub milestone per phase in [ADR 0007](0007-milestones-and-first-slice.md), from M0 to M6.
- **Epics and sub-issues.** Each milestone has one epic issue, and its work items are attached to it as GitHub sub-issues.
- **Labels.** Component labels are `daemon`, `coordinator`, `protocol`, `client-web`, `client-desktop`, `client-mobile`, `nix` and `signing`. Kind labels are `feature`, `spike` and `adr`.
- **Issue size.** Each issue is sized for one focused pull request of roughly 500 changed lines or fewer. It states acceptance criteria and the verification layer from [ADR 0028](0028-testing-strategy.md).
- **Detail by milestone.** M0 and M1 get full issues at creation. M2 to M6 get an epic with a short scope list and are broken into sub-issues when their milestone starts.

Pull requests land as described in [ADR 0005](0005-signed-fast-forward-landing-for-this-repository.md).

The design in `docs/design.md` and these ADRs are reviewed locally on a branch before any GitHub provisioning. Labels, milestones, epics and sub-issues are created only after the maintainer approves the design.

## Consequences

The issue tracker reflects agreed decisions rather than leading them. Later milestones stay coarse until their turn, which avoids rewriting stale issues. Each pull request maps to one issue, so review stays small.
