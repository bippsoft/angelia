# 0068. Task creation flow

- Status: Accepted
- Date: 2026-12-27
- Amended: 2026-12-28, `turn/start` names the agent and the move to `running` may already be made, under ADR 0070
- Amended: 2027-01-01, the daemon alone moves the task to `running`, since a late move from the client undid the `review` of a short turn

## Context

Issue #55 lets the user pick a repository, an agent and a prompt and create a task. It offers only repositories on connected daemons, shows the progress through workspace and environment preparation, and works from the keyboard alone. [ADR 0059](0059-interface-design.md) puts the new task button in the session column header, and #120 left it out until this issue. The Main mockups draw that button and no form behind it.

The pieces the flow needs exist on separate records.

- **Tasks.** [ADR 0054](0054-tasks-and-their-lifecycle.md) gives the client `task/create` and `task/update`, and every update is a client request in M1. A task stores no prompt, and the prompt goes to the daemon as the first turn.
- **Repositories.** [ADR 0055](0055-repository-registration-and-version-control-detection.md) lists them per daemon with `repository/list`. The coordinator stores none.
- **Daemons.** `GET /api/v1/daemons` of [ADR 0045](0045-daemon-enrollment-and-join-tokens.md) lists the enrolled daemons without saying which are connected. Under [ADR 0051](0051-routing-between-clients-and-daemons.md) the coordinator answers a request for a daemon it does not hold with -32001 at once.
- **Workspaces.** [ADR 0057](0057-task-workspaces.md) makes a workspace with `workspace/create` and returns the one a task already has on a repeat. Its consequences record that no daemon makes a workspace on its own when a task is created.
- **Environments.** [ADR 0061](0061-envrc-approval-and-loading.md) and [ADR 0062](0062-flake-devshell-environments.md) resolve the environment with `environment/resolve`. An `.envrc` without an approval is refused with -32006 and the file to approve, and a building devShell reports its last lines with `environment/status`.
- **Agents.** [ADR 0060](0060-client-settings.md) plans `harness/list` for the agents a daemon offers and preselects the first one while `new_task_agent` is unset. Neither the method nor the setting's storage exists yet. Issue #35 starts agent processes, and until it lands no daemon answers `turn/start`.

## Decision

**Form.** The route `/new` shows the new task form in the center column. The session column header holds a New task button that opens it, and the command `task.new` in the group `Tasks` opens it with `Alt+N`. The form has three fields.

1. **Repository.** One choice per repository, grouped by the name of its daemon and labeled by its path. The first repository is selected and takes focus when the form opens.
2. **Agent.** `claude` and `codex`, the two harnesses whose binaries every daemon carries under [ADR 0032](0032-agent-binaries-from-llm-agents-nix.md). No daemon reports its agents until `harness/list` exists, so every daemon is offered both, and `claude` is preselected as the first agent while `new_task_agent` is unset.
3. **Prompt.** Enter creates the task and Shift+Enter breaks the line, which is `send_with` at its ADR 0060 default of `enter`.

**Offers.** The page lists the daemons with `GET /api/v1/daemons` and sends `repository/list` to each one that is not revoked. A daemon that answers offers its repositories. A daemon the coordinator answers for with -32001 is named as not connected, and one that answers with another error is named with its message. Neither offers anything. The listing runs when the shell opens, each time the form opens and when the user asks with List again. No notification tells the page that a daemon connected, so a daemon that connects later appears with the next listing.

**Preparation.** `task/create` records the task and the page opens it. The page then runs three steps against the task's daemon and shows each one on the task page.

| Step | Requests | Done when |
| --- | --- | --- |
| Workspace | `task/update` to `preparing`, `workspace/create`, `task/update` with the workspace path | The task carries its workspace |
| Environment | `environment/resolve` | The daemon answers with the environment |
| Agent | `turn/start` with the prompt and the task's agent | The daemon started the turn |

While the environment resolves, the step shows the shell that builds and the last lines of each `environment/status` for the task. When the `.envrc` waits for approval, the step shows its path and content and an Approve and continue button, which sends `envrc/approve` with the hash the refusal named and resolves again. `workspace/create` has 11 minutes and `environment/resolve` 61 minutes. Each is one minute more than the longest command the daemon runs for it, which is a checkout of 10 minutes and a devShell build of 60 minutes, so the daemon's error arrives before the client gives up.

A refused or failed step stops the flow with its message and offers to try that step again. Each step can repeat, since `workspace/create` returns the workspace the task has and `environment/resolve` resolves again. The client does not move a stopped task to `failed`, because the cause is often a daemon that dropped and reconnects. The button that continues the flow takes focus when it appears, while focus is on the page or in the preparation panel. The panel takes focus when the page opens on it, so the steps are read out and the next Tab starts there.

**Thread.** The thread of a task is named by its task id. `turn/start` carries the task id in `routing.thread`, and `thread/read` and the other session methods of [ADR 0008](0008-wire-protocol.md) use the same id once the daemon hosts sessions.

**Names.** A sidebar row and the center header name a task by the last segment of its repository's path from the latest listing, and by the repository id when no listing names it. ADR 0058 names a row by its repository, and the id alone is a UUID.

## Consequences

The flow runs in the page that created the task, and its state lives in the page's memory. A reload, a logout or a closed tab ends it, and the task keeps the state and workspace it reached, which is usually `preparing`. The task page then shows the task's fields without the steps, and the prompt is lost, since no record stores it. Once the coordinator forwards new tasks to their daemon, as ADR 0054 and ADR 0057 foresee, the daemon runs these steps and reports them, and the page keeps only the form and the display.

Until #35 lands, every real daemon answers `turn/start` with method not found. A task created against one stops at the Agent step with "This daemon does not start agents yet." and stays in `preparing` with its workspace and environment ready. `turn/start` carries the prompt and, under [ADR 0070](0070-claude-code-sessions.md), the task's agent. A daemon that hosts sessions reports `running` before it answers `turn/start` and `review` once the turn ends, so the client makes no move to `running` of its own. A turn that ended before the client's move arrived was moved back to `running` by it, since the transition table lets a task leave `review` for a new turn. The model, thinking level and mode of ADR 0060 join it with `harness/list`.

The agent list is fixed in the client. An ACP agent of M2 or an agent definition of #122 needs `harness/list` before the form can offer it.

No interface registers a repository yet. A repository reaches the form only after a client sends `repository/register`, as the NixOS VM test does.

`@angelia/client` gains `CoordinatorApi.daemons`, `listOffers`, `prepare`, `approveEnvrc` and the agent list, and their unit tests run in the `web-test` check. `apps/web/e2e/daemon.ts` is a fake daemon that enrolls, dials the daemon WebSocket and answers routed requests from handlers a test sets. `apps/web/e2e/new-task.spec.ts` covers the offers of a connected and an unconnected daemon, a keyboard-only creation through an `.envrc` approval and a devShell build, and a step that runs again, in the `web-e2e` check.
