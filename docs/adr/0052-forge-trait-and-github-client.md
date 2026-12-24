# 0052. Forge trait and GitHub client

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0023](0023-forge-abstraction.md) has the daemon reach forges only through a `Forge` trait, with GitHub the one implementation in M1. Issue #44 defines that trait and its GitHub implementation. Issue #47 is its first caller. It pushes the signed commit to `angelia/<task>`, opens a pull request, waits for the required checks and fast-forwards the target, as [ADR 0020](0020-landing-flow.md) describes. [ADR 0022](0022-git-credentials-on-the-daemon.md) limits M1 to the user's own key or token on the daemon host. [ADR 0012](0012-secrets-through-nix.md) has every secret arrive through a systemd credential or a `*File` path, read by one loader.

ADR 0020 already has the daemon push with the pinned `git`, so the push needs nothing from a forge API beyond the credential `git` uses. ADR 0023 listed pushing among the trait's operations all the same.

The GitHub REST API, version `2022-11-28`, offers what the landing flow reads. The facts below come from GitHub's published REST documentation. No other tool's source or behavior was studied, so ADR 0003 calls for no specification step.

- `GET /repos/{owner}/{repo}/rules/branches/{branch}` returns every active ruleset rule that applies to a branch, at repository or organization level. Rules in rulesets set to `evaluate` or `disabled` are left out. Each rule has a `type`, such as `pull_request`, `required_signatures`, `required_linear_history` or `required_status_checks`. The last carries `required_status_checks`, a list of `context` names, each with an optional `integration_id` naming the app that must report it. The documentation does not say that classic branch protection appears in this list.
- A required check is met by a check run of that name from `GET /repos/{owner}/{repo}/commits/{ref}/check-runs` or by a commit status of that context from `GET /repos/{owner}/{repo}/commits/{ref}/status`. A check run has a `status` and, once `completed`, a `conclusion`. A commit status has a `state` of `error`, `failure`, `pending` or `success`. Lists take `per_page` up to 100 and a `page` number.
- `POST /repos/{owner}/{repo}/pulls` takes `title`, `head`, `base` and `body` and answers 201. It answers 422 on a validation failure, which covers a second pull request from the same head into the same base. `GET /repos/{owner}/{repo}/pulls` filters by `head` given as `owner:branch`, by `base` and by `state`.
- GitHub answers an exhausted rate limit with 403 and `x-ratelimit-remaining: 0`, or with 429.

## Decision

**Trait.** The `forge` module of `angelia-daemon` holds `Forge`, an `async_trait` so the landing flow can hold a `dyn Forge` chosen at run time. It has four operations.

- `open_pull_request` opens a pull request from a `TaskBranch` into a base branch. When the forge refuses one because it already exists, the open pull request from the same head into the same base is returned, so a resumed landing does not fail on its own earlier attempt.
- `pull_request` reads a pull request by number, which tells the landing flow that the forge marked it merged.
- `branch_rules` reads the rules in force on the target branch, as the required checks and whether pull requests, signatures and linear history are required.
- `checks` reads the state of each required check on one commit, named by a full SHA-1 or SHA-256 id so a branch name cannot stand in for the signed commit.

Pushing stays out of the trait, since `git` pushes under ADR 0020, and ADR 0023 is amended to say so.

**Forge-neutral types.** A repository is named by its path, such as `bippsoft/angelia`. A `TaskBranch` is built only from a task id of 1 to 64 ASCII letters, digits, `-` or `_`, and it is always `angelia/<task>`. A required check carries a name and an optional app id. Each check is `Missing`, `Pending`, `Passed` or `Failed`, and several reports of one check combine with a failure first, then a pending report, then a pass. The `verdict` function turns the results into `Passed`, `Waiting` or `Failed`. A branch with no required checks passes. Errors say whether a retry can help, which holds for an unreachable forge, a rate limit and an answer of 500 or above.

**GitHub client.** `forge::github::GitHub` calls the REST API through `reqwest` on the process default provider of [ADR 0034](0034-rustls-crypto-provider.md). `reqwest` already entered the graph through the OTLP exporter, so `Cargo.lock` gains no package. The API URL defaults to `https://api.github.com`, and GitHub Enterprise Server is reached through its `/api/v3` URL. The client refuses any URL other than `https`, or `http` to a loopback address for tests, so the token never crosses a network in the clear. Each request sends `X-GitHub-Api-Version: 2022-11-28`, has 30 seconds to complete, and marks its `Authorization` header sensitive. Lists are read 100 entries a page, for at most 10 pages.

**Required checks on GitHub.** Required checks are the union of every `required_status_checks` rule on the target branch. Check runs are read with `filter=latest`. A run that completed with `success`, `neutral` or `skipped` passes, a run with any other conclusion fails, and a run that has not completed is pending. A commit status of `success` passes, `pending` is pending, and `error` or `failure` fails. When a rule names an `integration_id`, only check runs from that app count, and commit statuses do not, since the status list names no app.

**Credential.** The daemon authenticates as the user with their own token, under ADR 0022. `forge::github::TOKEN` names the systemd credential `githubToken` and the option `--github-token-file`. The daemon's `secret` module is the one loader of ADR 0012, and the join token of [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) now goes through it as well. The token needs write access to contents and pull requests, and read access to checks and commit statuses.

## Consequences

Issue #47 wires the client into `angelia-daemon run`. It adds the `--github-token-file` option, its environment variable `ANGELIA_DAEMON_GITHUB_TOKEN_FILE` and a `githubTokenFile` module option passed through `LoadCredential`. Until then nothing in the daemon calls the forge.

A target branch protected only by classic branch protection shows no required checks, so the verdict passes at once. GitHub still enforces those checks on the fast-forward push and refuses it until they pass. The ruleset template in [`docs/github/`](../github/) keeps this repository on rulesets.

A rule that names an app is never met by a commit status that app posts, so such a check waits until the app reports a check run. A commit with more than 1,000 check runs or statuses is judged on the first 1,000.

The trait is shaped by GitHub alone until Forgejo arrives in M6, as ADR 0023 expects. The pull request and check types name no GitHub field, so a second forge needs its own mapping and no change to the landing flow.

The tests serve recorded GitHub answers from a local stand-in server, so they need no network and no account. No test reaches the real GitHub API, and issue #47 lists a manual check against GitHub.
