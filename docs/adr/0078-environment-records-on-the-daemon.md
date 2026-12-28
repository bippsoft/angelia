# 0078. Environment records on the daemon

- Status: Accepted
- Date: 2026-12-28

## Context

[ADR 0073](0073-environment-status-in-the-client.md) shows the environment of each task beside its session from what the page saw since it loaded. Its consequences name two gaps. After a reload, or for a task another client resolved, the status line reads `not resolved here` until a build reports or the user resolves. An `.envrc` that waits for approval reaches only the client whose `environment/resolve` asked, since the refusal of [ADR 0061](0061-envrc-approval-and-loading.md) is an answer and not a notification. Issue #166 closes both, and it asks that the record survive a restart of the daemon or that this record state why it does not.

The daemon is the source of truth for environments under the design. Every resolution runs through one function of the daemon, both for `environment/resolve` and for the resolution that `turn/start` makes when the task has none in memory under [ADR 0070](0070-claude-code-sessions.md). [ADR 0062](0062-flake-devshell-environments.md) sends `environment/status` to every client of the tenant while a devShell builds and once more when it ends. [ADR 0047](0047-daemon-dial-out-and-reconnect.md) has every state file of the daemon written through `enroll::store`, which replaces the file in one rename after two fsyncs on a blocking thread. [ADR 0056](0056-sqlite-synchronous-setting.md) governs the coordinator's database, which holds no environment.

## Decision

**Record.** The daemon keeps one `TaskEnvironment` per task, which is the last resolution of its environment. It holds the `task`, the `phase` of `building`, `ready`, `approval` or `failed`, the `source`, the flake output as `shell`, up to 40 lines of the build as `log`, the `error` of a refusal, the `EnvrcApprovalRequest` of an `.envrc` that waits as `approval`, and the `Environment` the daemon answered as `environment`. The request carries the whole `.envrc` and its SHA-256, so any client can show the file and approve it by its hash. The record names variables and never their values, as `Environment` does.

**Outcomes.** Each outcome of a resolution replaces the record of its task. A resolved environment is `ready`. An `.envrc` refused with -32006 is `approval`. A refusal with -32007 is `failed`, with the source, shell and log of its status when it carries one. A refusal before any source is tried, such as a task without a workspace or a task whose agent runs, records nothing, and neither does an internal error. While a devShell builds, each `environment/status` replaces the record with a `building` one that the outcome then replaces.

**Methods.** `environment/list` is a new request in the direction `client_to_daemon`. It takes no params and returns every record the daemon holds, ordered by task id. `environment/changed` is a new notification in the direction `daemon_to_client` that carries the new record after each outcome. The daemon sends it under the routing of the request without `client` and `request`, so the coordinator passes it to every client of the tenant as it does `environment/status`, and it goes out before the answer. A pending approval therefore reaches every client that is connected, and a client that connects later reads it through `environment/list`.

**Storage.** The outcomes live in `environment-records.json` in the state directory, mode 0600, written whole through `enroll::store` after each outcome. One lock is held across each write, so two outcomes cannot replace each other's. A `building` record lives only in memory, since a restart of the daemon ends the build, so after a restart the record is the last outcome before it. A record that could not be written stays in memory and is logged, since the resolution itself succeeded. Removing a task's workspace forgets its record.

**Client.** `@angelia/client` gains `recordFromDaemon`, which turns a `TaskEnvironment` into the `EnvironmentRecord` of ADR 0073, and `listEnvironments`. `apps/web/src/environments.ts` takes every `environment/changed`. After each listing of the tasks, which follows every connect and so every reload, it calls `environment/list` on each daemon the tasks name. A record from a listing never replaces one the page received after it asked, so a notification that crosses the answer wins. A daemon that does not answer is asked again with the next task of it the page learns.

## Consequences

After a reload the sidebar and the status line show each task's environment without a build, and a pending `.envrc` waits on every client of the tenant. The environment view still resolves only when the user asks.

The record survives a restart of the daemon. A `ready` record after a restart describes the last resolution, while the environment the agent runs in is resolved again for the next turn, since the sessions of ADR 0070 keep it in memory. A record also stays `approval` after `envrc/approve` until the next resolution, which the web client makes at once.

Each outcome costs one write of the file with two fsyncs off the runtime thread. The file holds the whole `.envrc` of each pending request, as `envrc-approvals.json` holds hashes, and it is private to the daemon's user.

A removed workspace sends no notification, so a client keeps its record of that task until it reloads. The protocol gains `EnvironmentPhase`, `TaskEnvironment`, `EnvironmentListParams`, `EnvironmentListResult`, `environment/list` and `environment/changed`, and `just codegen` carries them into `packages/protocol`. The coordinator routes both by the direction table and needs no change. ADR 0073 is amended so that the page also reads the daemon's records.

The daemon's unit tests cover the outcomes, the building record, a restart and a removal, and the routing of `environment/changed`. The NixOS VM test reads the record of an `.envrc` before and after its approval, the `environment/changed` of a flake build and the record of a failed build, and reads the pending request again after the daemon restarts. `apps/web/e2e/environment.spec.ts` covers the records after a reload and an outcome another client asked for.
