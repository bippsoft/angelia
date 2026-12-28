# 0073. Environment status in the client

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-28, the page also reads the records the daemon keeps under ADR 0078

## Context

Issue #61 shows beside each session how its environment was resolved, its build and cache state and its `.envrc` approval state. The source reads as `envrc`, `flake`, `devenv` or `fallback`, a build failure links to the log, and a pending `.envrc` approval can be acted on. [ADR 0018](0018-task-environments.md) foresees environment state as data the UI shows beside each session, and [ADR 0058](0058-session-sidebar.md) left that to this issue.

The records behind the environment give the client three things.

- **Answers.** `environment/resolve` of [ADR 0061](0061-envrc-approval-and-loading.md) answers with the `Environment`, refuses an unapproved `.envrc` with -32006 and the file to approve, and refuses anything else with -32007. [ADR 0062](0062-flake-devshell-environments.md) adds the `FlakeShell` facts and a failed `EnvironmentStatus` as the `data` of a failed build. Only the client that asked receives the answer.
- **Notifications.** `environment/status` reaches every client of the tenant while a devShell builds and once more when it is ready or failed.
- **devenv.** [ADR 0066](0066-generated-fallback-flakes.md) refuses a workspace whose first source is `devenv.nix` with -32007 and a message alone, and `EnvironmentSource` has no value for it.

The daemon keeps no record of a task's environment that a client can read. [ADR 0065](0065-agent-process-supervision.md) refuses `environment/resolve` while the agent of the task runs. [ADR 0059](0059-interface-design.md) draws an environment alert in the status line and an Environment view with the source, the build facts and the `.envrc` alert, and the EnvStates reference screen draws the sidebar row, the status line segment and the view for eight configurations. [ADR 0068](0068-task-creation-flow.md) resolves the environment during preparation and shows the last lines of a build there.

## Decision

**devenv.** `EnvironmentSource` gains `devenv`. The daemon refuses a workspace whose first source is `devenv.nix` with -32007 as before, and the `data` of the error is now an `EnvironmentStatus` with the source `devenv`, the state `failed`, `devenv.nix` as `shell` and the refusal as `error`. The client then names the source from data and not from the message. Once devenv arrives in M2, the same value names a resolved environment.

**Records.** `@angelia/client` folds each event into one `EnvironmentRecord` per task, and the later event wins. `recordStatus` takes a notification and `recordOutcome` the answer to a request, which `resolveEnvironment` returns as resolved, an approval request or a refusal with its status. An error that says nothing of the environment, such as a daemon that is not connected, stays an error of the request. A record is in one of four phases, which are `building`, `ready`, `approval` and `failed`, and it holds the source, the flake output, the last lines of the build, the error, the approval request and the facts of the last answer. `apps/web/src/environments.ts` holds the records in the page's memory. It takes every `environment/status`, every answer of the preparation's environment step and every answer the environment view asks for, and logging out forgets them.

**Beside each session.** A sidebar row shows the environment icon in the color of the phase, with `flake · ready` or the like as secondary text in details mode and as text for assistive technology otherwise. A row whose `.envrc` waits for approval needs the user, so it carries `data-attention`, the heading counts it and `sidebar.attention` stops at it. A failed environment is not counted, as ADR 0058 does not count a failed task.

**Status line.** The status line of the open task gains the environment segment after the agent. It reads as the source and phase, or `not resolved here` while the page knows no environment for the task, and it opens the environment view. For a failed environment it opens the view at the build log.

**Environment view.** The route `/tasks/$taskId/environment` shows the environment of a task. It is no tab, so no tab is current there. Its toolbar names the phase and holds Resolve, which reads Resolve again once a record exists, and Rebuild for `flake` and `fallback`, which sends `rebuild`. Both are disabled while the task is `running` or `waiting`, since the agent then runs and the daemon refuses, and Resolve is disabled for a task without a workspace.

1. **Approval.** An `.envrc` that waits shows its path, its hash and its whole content with Approve this .envrc, which sends `envrc/approve` with the hash the request named and resolves again. While the preparation of ADR 0068 waits on the same file, the button continues that flow instead, so the agent still starts afterwards.
2. **Failure.** A failed environment shows its error.
3. **Source.** The four sources are listed in the order of ADR 0018. A source before the one the daemon took reads as not present, since the daemon takes the first one a workspace has, and a source after it reads as not reached. The taken source reads as in use once ready, and otherwise as its phase.
4. **Build.** A ready environment shows the flake output, the build time, the cache state, the drift of `flake.lock` for a flake and the number of variables set and removed. Details mode adds the lock hash and the names of the variables.
5. **Build log.** The last lines of the build carry the id `build-log`, and a link to the view with that hash moves focus to them.

**Inspector and preparation.** Waiting on you in the inspector gains Approve the .envrc and See why the environment failed, which open the view, the second at the build log. A preparation whose environment step the daemon refused links to the view at the build log.

**Tests.** `packages/client/src/environment.test.ts` covers the records and `resolveEnvironment` in the `web-test` check. `apps/web/e2e/environment.spec.ts` covers the source beside a session and in the status line, a build another client started, the view and Rebuild, a failed build and its log, an `.envrc` approved from the view and the `devenv` refusal in the `web-e2e` check. The daemon's unit test checks the `data` of the `devenv` refusal.

## Consequences

The page knows only the environments it saw since it loaded. After a reload, or for a task another client resolved earlier, the segment reads `not resolved here` until a build reports or the user resolves. An `.envrc` that waits for approval reaches only the client that asked, since the refusal is an answer and not a notification. A daemon method that reports the last environment of each task would close both gaps, and a later issue can add it beside the records ADR 0061 leaves out. [ADR 0078](0078-environment-records-on-the-daemon.md) closes them with `environment/list` and `environment/changed`, which the page reads after each listing of the tasks and on each change, so the page's records now start from the daemon's.

Resolving to look is not free. An approved `.envrc` runs again through direnv, and a flake without a tracked `flake.lock` builds again, while a cached shell runs no `nix`. The view therefore resolves only when the user asks.

The view departs from the Env mockup and the EnvStates sheet where no method supplies the data. Open terminal waits for the Terminal view. The `.envrc` alert has no View diff or Revert file, since no method diffs the `.envrc` against its approved content, and no Skip, use flake, since ADR 0018 never skips an `.envrc`. The fallback has no Show generated flake, and lock drift has no link to a diff until the Review view exists. The sources are named by their protocol values, so `envrc` replaces the sheet's `direnv`. The sheet gives a repository with only `devenv.nix` the fallback until M2, while ADR 0066 refuses it, and the view shows the refusal.

ADR 0058 is amended so that a pending `.envrc` approval needs the user. ADR 0059 is amended so that the status line carries the environment segment. ADR 0066 is amended so that the `devenv` refusal carries its status. The protocol gains `EnvironmentSource::Devenv`, and `just codegen` carries it into `packages/protocol`. `@angelia/client` gains `EnvironmentRecord`, `recordStatus`, `recordOutcome`, `resolveEnvironment` and `environmentLabel`, and `ENVIRONMENT_TIMEOUT_MS` moves to its environment module.
