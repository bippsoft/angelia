# 0065. Agent process supervision

- Status: Accepted
- Date: 2026-12-27
- Amended: 2026-12-28, `manual` and the signal through bubblewrap confirmed under ADR 0070

## Context

[ADR 0015](0015-claude-code-integration.md) runs `claude` in stream-json mode over stdio and [ADR 0016](0016-codex-integration.md) runs `codex app-server` over stdio. Issue #35 starts, stops and restarts these processes, and the Claude Code adapter of issue #36 and the Codex adapter of issue #39 build on it. [ADR 0018](0018-task-environments.md) resolves the environment of a task before its agent starts, and [ADR 0061](0061-envrc-approval-and-loading.md) and [ADR 0062](0062-flake-devshell-environments.md) give the daemon a `ResolvedEnvironment` to apply to the agent's process. ADR 0062 leaves to this issue whether the launcher runs the devShell's `shellHook`. ADR 0061 relies on no agent running in a workspace while its `.envrc` loads.

[ADR 0032](0032-agent-binaries-from-llm-agents-nix.md) pins `claude` and `codex` in `daemon-tools`, and the modules put its `bin` first on the daemon's `PATH`. A task environment puts the devShell's or the `.envrc`'s own `PATH` first, so a command named `claude` resolved there can name a binary the project ships or an agent wrote. [ADR 0019](0019-agent-permissions-and-approval-rules.md) refuses every mode that skips permissions until a sandbox tier backs the agent, and [ADR 0060](0060-client-settings.md) also allows Plan only.

[ADR 0054](0054-tasks-and-their-lifecycle.md) makes every task update a client request in M1 and expects a daemon to coordinator method, with a check that a daemon updates only its own tasks, once the daemon hosts sessions. In its transition table `failed` leads only to `archived`. [ADR 0057](0057-task-workspaces.md) expects the coordinator to tell the daemon about tasks before an archive can act on the daemon.

The help text of the pinned `claude` 2.1.356 and `codex` 0.179.0 shows the following.

- `claude` has `--dangerously-skip-permissions`, which bypasses all permission checks, and `--allow-dangerously-skip-permissions`, which offers that bypass as an option. `--permission-mode` takes `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk` or `plan`, and `--settings` loads more settings from a file or a JSON string.
- `codex` has `--dangerously-bypass-approvals-and-sandbox`, which skips all confirmation prompts and runs commands without a sandbox, and `--approve-for-me`, which routes approval requests through automatic review. `-a` or `--ask-for-approval` takes `on-request` or `never`, and `-s` or `--sandbox` takes `read-only`, `workspace-write` or `danger-full-access`.
- `codex app-server` takes `-c` or `--config` with a `key=value` override of a configuration key, whose value parses as TOML or else as a literal string.

No other tool's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Supervisor.** `crates/angelia-daemon/src/agent.rs` holds the `Supervisor`, which an adapter asks to start the agent of a task. The adapter names the agent, the arguments its protocol needs and any variables of its own. The supervisor returns the process's standard input and output for the adapter to speak its protocol over, and a channel that reports the exit. It allows one agent per task and refuses a second start while the first one runs.

**Binaries.** The daemon starts agents from one directory, named by `--agent-dir` or `ANGELIA_DAEMON_AGENT_DIR`. The NixOS module sets it to the `bin` of `toolsPackage` in the unit's environment, and the nix-darwin and Home Manager launcher sets it the same way. The daemon runs `claude` or `codex` from that directory by its absolute path and never looks it up on a `PATH`. A daemon without the directory, or with a relative one, refuses every start.

**Process.** The agent runs in the task workspace. Its environment is the daemon's own without the variables that configure the daemon, which are `ANGELIA_DAEMON_AGENT_DIR`, `ANGELIA_DAEMON_COORDINATOR_URL`, `ANGELIA_DAEMON_JOIN_TOKEN_FILE` and `CREDENTIALS_DIRECTORY`. The resolved environment is applied on top as ADR 0061 describes, and the adapter's variables last. A unit test checks the list against every variable the daemon's command line reads. The launcher does not run the devShell's `shellHook`, since running it means running project shell code in a `bash` around every agent start, and the cached variables of ADR 0062 leave it out. A project that needs its hook loads the flake through an `.envrc` with `use flake`, which direnv runs with the hook. The supervisor reads standard error itself and keeps its last 40 lines for the exit report. Each agent leads its own process group, so a signal to the group reaches the tools the agent started.

**Permissions.** Until a sandbox tier exists, the supervisor refuses arguments that let the agent act without the user. For `claude` it refuses both skip flags, and it requires `--permission-mode` with `manual` for the default approval mode of ADR 0019 or `plan` for Plan only under ADR 0060. It refuses `acceptEdits`, `auto`, `bypassPermissions` and `dontAsk`. The help text does not describe `manual`, so issue #36 confirms that it asks before each action on the pinned version. [ADR 0070](0070-claude-code-sessions.md) records that the pinned binary reports `manual` as its `default` mode and that the flag wins over a mode a workspace settings file chooses. The mode must be named, since a settings file in the workspace or the user's home could otherwise choose one, and the agent can write the workspace's files. For `codex` it refuses `--dangerously-bypass-approvals-and-sandbox`, `--approve-for-me`, the approval policy `never`, the sandbox mode `danger-full-access`, and `-c` overrides of `approval_policy` to `never` or of `sandbox_mode` to `danger-full-access`. The App Server also takes an approval policy and a sandbox in its own requests, and the Codex adapter of issue #39 applies the same rule to them. A refused start, a missing directory and a missing binary are the new `error_code::AGENT_REFUSED`, -32008, which an adapter returns to the client that asked.

**Signals and stops.** An interrupt sends SIGINT to the agent's process group, which is how the daemon interrupts `claude` under [ADR 0040](0040-fake-agent-transcripts.md). A stop sends SIGTERM to the group and SIGKILL after 10 seconds, and it names why the daemon stops the agent, which is an archive, a shutdown or a restart. Once the agent has exited, the supervisor sends SIGKILL to its group, so no tool it started outlives it. The supervisor never starts an agent again on its own, since only the adapter can resume the agent's session, with `--resume` for `claude` under ADR 0060 and with the thread for Codex. A restart is a stop for a restart and a new start. `environment/resolve` is refused while the agent of its task runs, so an adapter that restarts resolves the environment between the stop and the start, and ADR 0061 still holds.

**Task state.** The supervisor reports each process to the coordinator.

| Event | Reported state |
| --- | --- |
| The agent started | `running` |
| The agent exited without being stopped, with any status | `review` |
| The daemon stopped the agent at a shutdown | `review` |
| The daemon stopped the agent for an archive or a restart | none |

An exit with an error status moves the task to `review` and not to `failed`. A failed task can only be archived under ADR 0054, while the workspace and the agent's session outlive a crash, so the user's next turn resumes the work. The client sees the status and the last lines of standard error in `agent/status`. A start that fails reports nothing, and the adapter answers the request that caused it with the error. Adapters report `waiting` and `running` during approvals through the same supervisor.

**Protocol.** `Direction` gains `daemon_to_coordinator` and `coordinator_to_daemon`, and `angelia_protocol::agent` holds the params of three notifications.

| Method | Frame | Direction | Params |
| --- | --- | --- | --- |
| `agent/status` | notification | daemon to client | `AgentStatus`, the task, the binary, `running` or `exited`, and once exited the status, the signal, why the daemon stopped it and up to 40 lines of standard error |
| `task/report` | notification | daemon to coordinator | `TaskReport`, the task and the state the daemon sees it in |
| `task/archived` | notification | coordinator to daemon | `TaskArchived`, the task |

The daemon sends `agent/status` and `task/report` under the tenant of its enrollment record and without `routing.daemon`, which the coordinator fills in. `agent/status` goes to every client of the tenant under [ADR 0051](0051-routing-between-clients-and-daemons.md). The coordinator reads `task/report` itself and drops it unless the task belongs to the daemon on that connection. A report of the stored state changes nothing. Any other state is stored through `update_task` under `can_move`, and `task/changed` reaches the subscribers as for a client's update. A move the table refuses is logged. When the task is archived, the coordinator sends `task/archived` back instead. A client's `task/update` that archives a task also sends `task/archived` to the task's daemon, when that daemon is connected to the replica. The daemon stops the agent of an archived task and forgets its reports. The router passes no `daemon_to_coordinator` message to a client, and the coordinator ignores a client's notification of either new direction as it ignores every notification addressed to it.

**Reconnect and shutdown.** The daemon keeps the last state it reported for each task since it started. On each new connection it reports every one of them again, which repairs a report that a lost connection missed and tells the daemon of an archive it missed. On SIGTERM or SIGINT the daemon stops every agent before it closes the connection and sends their reports before the close. The durability of ADR 0054 does not change, since moves to `running` and `review` stay at `NORMAL` and the daemon reports them again.

## Consequences

Issues #36 and #39 build a `Launch` with their arguments and read and write the pipes the supervisor returns. The Claude Code adapter passes `--permission-mode manual`, or `plan` for Plan only, and the fake agent accepts either. The daemon's tests drive `angelia-fake-agent` through a link named `claude` in the agent directory, and a shell script stands in for an agent that ignores SIGTERM.

The reports live in the daemon's memory. A daemon killed without SIGTERM leaves its tasks `running` at the coordinator and its agents running in their own process groups. systemd ends those agents with the unit's control group, and the launchd agents of the nix-darwin and Home Manager modules have no such cleanup in this change. The SIGKILL sent to a group after its leader exited can reach another group whose id was reused in the moment between the two, which the operating system makes unlikely but does not exclude.

On Linux `claude` runs inside the `buildFHSEnv` wrapper of ADR 0032, and whether a signal to the group reaches `claude` through bubblewrap is not shown yet. Issue #36 checks it in the NixOS VM test, which under ADR 0070 interrupts the fake agent inside the same wrapper and reads its exit status 0. The signal reaches `claude`, and it also reaches the `bwrap` parent, which ADR 0070 makes ignore SIGINT and SIGTERM so it does not take the agent down with it.

A client that is not connected misses `agent/status`, and the task state it reads after reconnecting still carries the outcome. The web client does not show `agent/status` yet.

The protocol gains `AgentState`, `AgentStop`, `AgentStatus`, `TaskReport`, `TaskArchived`, `Direction::DaemonToCoordinator`, `Direction::CoordinatorToDaemon` and `error_code::AGENT_REFUSED`. `just codegen` carries them into `packages/protocol`, and `packages/client` gains `errorCode.agentRefused` and counts only the two client directions as methods a client sends.
