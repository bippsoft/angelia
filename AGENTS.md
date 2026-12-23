# Working in Angelia

Angelia is a Nix-native environment for agentic software development. Coding agents work on development hosts in isolated, reproducible workspaces, and their work reaches a protected branch only after a human has reviewed it and signed the exact commit with their own OpenPGP key.

## Before you start

1. Read `docs/design.md`. Its last section indexes every ADR in `docs/adr/`.
2. Read every ADR the issue links under References.
3. Check the issue's Depends on list. Confirm each dependency has landed on `main`, and report one that has not instead of building on it.
4. Treat the acceptance criteria as the scope. An issue is sized for one pull request of roughly 500 changed lines.

## Reimplementation from specifications

ADR 0003 governs every behaviour Angelia matches from another tool.

1. Where we study another project, a review step writes a specification in prose describing behaviour, data shapes and protocols. The specification contains no code, no identifiers copied verbatim and no copied comments.
2. Implementation works from the specification and this repository, not from the other project's source.
3. Code we do take from another project, as a dependency or a vendored copy, keeps its licence and notices. `cargo-deny` and the JavaScript licence check enforce the allowed licences under ADR 0002.

Specifications are working material. Keep them out of the repository and out of commits.

## Workflow

ADR 0005 reserves the signature for the maintainer, so your part ends at an unsigned commit.

1. Work one issue on one branch, created from `main`.
2. Commit with `git commit --no-gpg-sign`. `commit.gpgsign` may be on globally, and the flag keeps your commits unsigned.
3. Leave the branch local once its commits are made. The maintainer shapes the history, signs it with a YubiKey, pushes it, opens the pull request and lands it on `main` by fast-forward.

Signing, `git push`, `gh pr create` and any merge are the maintainer's acts. Report the branch and its commits and stop there.

## Commit messages

Match the existing history in `git log`.

- **Subject.** Verb-first, Title Case, ending in a period, as in `Add Design Document + Architecture Decision Records 0001 to 0030.`
- **Independent items.** Join them in one subject with `+`.
- **Body.** Comma-joined clauses naming each file touched, with a serial comma, as in `Add docs/adr/0031-diff-viewer.md, update docs/design.md, and amend docs/adr/0025-frontend-stack.md to match.`
- **Form.** Start with the verb, with no conventional-commit prefix such as `feat:`. Leave out first person, colons, semicolons and em dashes.
- **Trailers.** End the message at the body. Omit `Co-Authored-By`, `Claude-Session`, `Generated with` and any other line naming a tool, a co-author or a session.

## Verification

ADR 0028 defines the layers. Every change names the layer that verifies it.

- **Unit.** Rust crate tests with `cargo nextest`. Storage tests run against both SQLite and Postgres per ADR 0010.
- **Fake agent end to end.** `angelia-fake-agent` replays scripted transcripts, so no vendor login is needed. A protocol change updates its transcripts.
- **NixOS VM test.** One coordinator and two daemons with a local bare git remote.
- **Playwright.** The web client driven against the fake agent.
- **Manual.** Steps a human runs, written out in the pull request.

Run `nix flake check` once `flake.nix` exists, since it reaches every layer and is the command CI runs. Before then, run the narrowest command for the layer the issue names. Report each command you ran with its result, and name each check you did not run.

## Decisions

A new decision becomes an ADR in `docs/adr/` in the same change. A spike always ends in one.

1. Take the next free number and name the file `NNNN-kebab-case-title.md`.
2. Copy the shape of an existing record such as `docs/adr/0028-testing-strategy.md`. That is a `# NNNN. Title` heading, `- Status:` and `- Date:` lines, then `## Context`, `## Decision` and `## Consequences`.
3. Set the status to `Proposed`. The maintainer marks it `Accepted`.
4. Add a row for it to the Decision records table at the end of `docs/design.md`.

When the work contradicts an accepted ADR, amend that ADR and `docs/design.md` in the same change, or stop and report the conflict.

## Prose

These rules cover documentation, ADRs, code comments, commit messages and anything you report.

- **Dashes.** Use no em dash and no en dash. Split the sentence, or subordinate with `while`, `since`, `because` or `which`.
- **Punctuation.** Use colons, semicolons and parentheses rarely, about one of each per thousand words. A semicolon between clauses becomes a full stop.
- **Vocabulary.** Leave out promotional words such as `robust`, `seamless`, `powerful`, `comprehensive`, `leverage` and `streamline`. State the fact and its consequence.
- **Spelling.** British, as the existing documents use it, so `licence` and `behaviour`.
- **Identifiers.** Name files, options, commands and versions exactly, in backticks.
