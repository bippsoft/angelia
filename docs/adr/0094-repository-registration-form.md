# 0094. Repository registration form

- Status: Accepted
- Date: 2026-12-30

## Context

[ADR 0055](0055-repository-registration-and-version-control-detection.md) gives the daemon `repository/register` and `repository/list`, and [ADR 0066](0066-generated-fallback-flakes.md) adds `packages` to the registration beside the devShell name `shell` of [ADR 0062](0062-flake-devshell-environments.md). Until issue #204 no client called `repository/register`, so the new task form of [ADR 0068](0068-task-creation-flow.md) offered no repository on a fresh install. The tests and the NixOS VM test registered theirs through the protocol directly.

Three facts shape the form.

- **No method lists the connected daemons.** `GET /api/v1/daemons` of [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) lists every enrolled daemon, revoked ones included, and says nothing of the connection. The new task form already learns which daemons are connected from `listOffers`, since the coordinator answers `repository/list` for a daemon it cannot reach with -32001.
- **A refusal does not name its param.** The daemon refuses a repository it cannot detect with -32002, and a malformed path, devShell name or package with -32602. Neither error carries the param in its `data`. The daemon checks the devShell name first, then each package in order, then the path, and each -32602 message quotes the value it rejects in backticks.
- **No notification follows a registration.** ADR 0055 leaves other clients to list again, and the page that registers already holds the answer.

This record was written from this repository alone. No other project's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Place.** The new task page at `/new` carries the form below the new task fields, as its own panel and its own `<form>`, under the heading Register a repository. The hint shown when no repository is offered points to it.

**Daemons.** The Daemon field offers each daemon whose last `repository/list` succeeded, by the name it enrolled with, so a revoked daemon and one that is not connected are left out. List again refreshes the field with the repository field.

**Fields.** Path is required and is sent trimmed. devShell is optional, and an empty value leaves `shell` out so the daemon returns to `default`. Fallback packages takes nixpkgs attribute paths separated by spaces, commas or new lines, and an empty value leaves `packages` out, which empties the list. The client checks none of the three itself, so every rule stays with the daemon.

**Refusals.** `registrationFailure` in `@angelia/client` picks the field for the daemon's message.

1. -32001 and -32601 concern the daemon.
2. -32002 concerns the path, and the `command` of its `RepositoryRefusedData` shows under the message in the code face.
3. -32602 concerns the devShell name when the message quotes the name sent, else the packages when it quotes one of them, else the path.
4. Any other failure shows under the form.

The message shows beside its field, which carries `aria-invalid` and names the message with `aria-describedby`.

**Offers.** A registration puts the daemon's answer into that daemon's offer at once. An answer whose id is already offered replaces it, since registering a path again keeps its id under ADR 0055, and a new one is appended. The new task form then selects the repository registered. Under the repository field the form shows the version control, the devShell and the fallback packages the selected repository holds.

## Consequences

A fresh install reaches its first task from the web client alone. The web client can register and update a repository, but it cannot remove one, since no method removes a repository yet.

The choice of field for -32602 depends on the daemon quoting the rejected value and on the order of its checks. A daemon that changes either moves a message to the path field, which still shows the message. A later protocol version can name the param in the `data` of -32602, and `registrationFailure` would then read it.

Another client of the tenant still learns of the registration only when it lists again, as ADR 0055 records.

The Playwright spec `register-repository.spec.ts` runs the real daemon of `e2e/host.ts`, so the refusals come from the daemon's own detection. It creates a jj repository that is not colocated, so the `web-e2e` check puts the `jj` of `daemon-tools` on its `PATH` beside `git` and `direnv`.
