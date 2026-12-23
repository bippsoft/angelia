# 0005. Signed fast-forward landing for this repository

- Status: Accepted
- Date: 2026-12-19

## Context

The argument of the product is that a human signs what lands. GitHub's merge methods do not preserve that. A squash or merge commit is signed with GitHub's web-flow key, and a rebase merge writes commits GitHub cannot sign at all. A commit only shows as verified for its author when the author signs it locally and it reaches the target branch by fast-forward. Following the same rule in this repository costs little now and makes the repository the first test case for the landing flow it builds.

## Decision

`main` in `bippsoft/angelia` is protected by a ruleset that requires signed commits, linear history and passing status checks. The squash and merge buttons are disabled. Work happens on branches as unsigned commits, and the history is shaped and then signed once with the maintainer's YubiKey before it is pushed. A pull request runs CI, and when the checks pass the same signed SHA is pushed to `main` as a fast-forward, after which GitHub marks the pull request merged. The maintainer is a bypass actor for any rule that would otherwise demand a pull request merge.

The ruleset used here is the same template that ships with the landing documentation in [ADR 0020](0020-landing-flow.md). It lives in [`docs/github/`](../github/) with the merge settings and the commands that apply both. It has no pull request rule, so it lists no bypass actor.

## Consequences

Every commit on `main` verifies as the maintainer's. Rewriting a branch after signing drops the signatures, so shaping happens before signing. Agents working on this repository commit unsigned and never push to `main`, which keeps the final signature a human act.
