# 0054. Tasks and their lifecycle

- Status: Accepted
- Date: 2026-12-24
- Amended: 2026-12-29, the `landed` audit event in the transaction of the move to `landed`
- Amended: 2026-12-29, the stop of the last landing that a task carries under ADR 0085
- Amended: 2027-01-02, the moves a client makes with `task/update` and the moves left to the task's daemon, after #210

## Context

[ADR 0008](0008-wire-protocol.md) makes the coordinator the source of truth for tasks, and `docs/design.md` describes the lifecycle of a task from creation to landing. Issue #28 stores tasks with their repository, daemon, agent, workspace and state, exposes create, list and update over the protocol, and pushes task changes to subscribed clients. Its states are created, preparing, running, waiting, review, landing, landed, failed and archived. The session sidebar of issue #54, the task creation flow of issue #55 and the VM test of issue #49 read this state.

Two updates of one task can arrive at once, from two clients or later from a client and a daemon. A check of the transition against a state read before the other update committed would let both pass. The protocol until now had three directions, and none of them covers a message the coordinator sends to clients on its own account. Routing under [ADR 0051](0051-routing-between-clients-and-daemons.md) passes a daemon's `daemon_to_client` message on to clients, so a task notification of that direction would let a daemon report task changes that never happened.

## Decision

**Protocol.** `angelia_protocol::task` defines `TaskId`, `TaskState`, `Task` and the params and results of four methods.

| Method | Frame | Direction | Params | Result |
| --- | --- | --- | --- | --- |
| `task/create` | request | client to coordinator | daemon, repository, agent | the task |
| `task/list` | request | client to coordinator | optional `subscribe` | every task of the tenant |
| `task/update` | request | client to coordinator | task, optional state, optional workspace | the task |
| `task/changed` | notification | coordinator to client | the task | |

`Direction` gains `coordinator_to_client`. The router routes only `client_to_daemon` and `daemon_to_client`, so it drops a `task/changed` from a daemon, and the coordinator ignores one from a client as it ignores every notification addressed to it. The daemon is named in the params of `task/create` and not in `routing.daemon`, since the coordinator answers the request itself.

A task carries its id, daemon, repository, agent, optional workspace, state, a revision, and its creation and last change times in milliseconds since the Unix epoch. Under [ADR 0085](0085-reasons-a-landing-stopped.md) it also carries `landing_stopped`, the code and message of the last landing that stopped, from the report of `review` that ended it until the next move to `landing`. The revision is 1 at creation and grows by one with each change. Repository and agent are strings. The daemon decides which repositories and agents it offers, and an ACP agent of M2 has a name the protocol cannot list ahead of time.

**Transitions.** `storage::can_move` is the one transition table. A task moves from created to preparing, from preparing to running, between running and waiting, from running or waiting to review, from review back to running or on to landing, and from landing to landed or back to review. Every state before landed may fail. Every state but landing and archived may be archived, so a landing in progress has to land, return to review or fail first. Archived has no successor, and no state moves to itself. A unit test reads the table in the function's documentation and compares it with the function.

**Movers.** `storage::may_move` narrows the table by who asks, which `TaskChange` names as `Mover::Client` or `Mover::Daemon`. The task's daemon makes every move the table allows with `task/report`. A client's `task/update` makes three changes, which are the ones the task creation flow of [ADR 0068](0068-task-creation-flow.md) and the user make.

| Change | Why a client makes it |
| --- | --- |
| `created` to `preparing` | The preparation of ADR 0068 starts before the daemon has the task |
| The workspace path | The client records the path `workspace/create` returned |
| To `archived`, from any state the table allows | An archive is the user's act, and it sends `task/archived` under [ADR 0065](0065-agent-process-supervision.md) |

Every other move reports what the daemon's agent or landing did, so a client's `task/update` to `running`, `waiting`, `review`, `landing`, `landed` or `failed` is refused with `TASK_TRANSITION_REFUSED` and data naming the current and the requested state, as a move the table refuses is. Clients need no new code for it. Each backend checks `may_move` under the same write lock as the table, and the shared conformance cases try every pair of states as a client on both backends.

**Storage.** `TaskStorage` is a supertrait of `Storage` beside `DaemonStorage`. Migration `0006` adds a `task_states` lookup table, so a later state costs one `INSERT` as the audit actions of [ADR 0038](0038-audit-log-schema-and-api.md) do, and a `tasks` table whose `daemon_id` references `daemons` and whose `created_by` references `users`. A task belongs to its daemon's tenant. `create_task` inserts by selecting from `daemons`, so it stores nothing for a daemon that is unknown, revoked or in another tenant. `update_task` reads the task under the write lock, which `BEGIN IMMEDIATE` takes on SQLite and `SELECT ... FOR UPDATE` on Postgres, checks `may_move` for the change's mover against the state it read, and writes the new state, the workspace and the next revision in the same transaction. A second update waits and checks against the state the first one left. The change time never steps back behind the last change. Shared conformance cases try every pair of states, run concurrent moves from one state, and run on both backends.

**Durability.** [ADR 0056](0056-sqlite-synchronous-setting.md) runs SQLite at `synchronous = NORMAL` and sends a write through the durable connection when it withdraws a credential, or when another program keeps or acts on its result and repeating the request cannot repair a loss. No task write withdraws a credential. `update_task` chooses the connection by the state it moves to, so one move can be durable while another of the same task is not.

- **`create_task` is durable.** The coordinator forwards the new task to its daemon, which makes a workspace under the task's id. A lost row leaves that workspace with no task, and a repeated `task/create` makes a task under a new id, so the repeat cannot repair the loss. ADR 0056 names this write.
- **A move to `landing` is durable.** The daemon builds the final commit and the signer signs it once the task is landing. A lost move returns the task to `review` while the landing goes on outside the coordinator.
- **A move to `landed` is durable.** It records a fast-forward push the remote has already accepted, which a repeat cannot redo. A lost move leaves the task `landing` for a commit that is already on its branch.
- **Moves to `preparing`, `running`, `waiting` and `review` stay at `NORMAL`.** Each reports progress of the daemon, which is the source of truth for workspace state and reports it again on its next change or after a reconnect.
- **Moves to `failed` and `archived` stay at `NORMAL`.** A failure is reported again by whoever saw it, and an archive is the user's act, which the user repeats. No program acts on either in M1. A later issue that removes a workspace on archive makes that move durable.
- **A workspace change stays at `NORMAL`.** The daemon made the workspace and reports its path again, so a lost path is repaired by the next report.

**Delivery.** The connection marks a client that calls `task/list` with `subscribe` before it reads the list, so a change committed after the read is pushed. After each create and each stored update the coordinator sends `task/changed` to every marked client of the tenant on its replica, the caller included. A change and a listing can cross, and two changes can be pushed out of commit order, so a client keeps the task with the higher revision. The TypeScript client replays a subscription after a reconnect, which lists the tasks again.

**Landed.** A move to `landed` is the one task change the audit log records. The daemon of [ADR 0076](0076-verified-landing-by-fast-forward.md) reports it with `task/report`, whose optional `landed` names the registered repository, the target ref, the full id of the landed commit and the fingerprint of the primary key whose signature `gpgv` verified. `TaskChange` carries that landing to `update_task`, which checks `can_move` first, then refuses with `StorageError::InvalidLanding` a move to `landed` without a landing and any other change with one. After it writes the task's row it appends a `landed` event in the same transaction. The event's actor is the task's daemon, its subject is the task, and migration `0010_landing_audit.sql` adds the four landing columns it fills. An append that fails rolls the move back, so the task stays `landing` at its revision and the error is logged. A report of `landed` without its landing is dropped. A client's `task/update` to `landed` is `TASK_TRANSITION_REFUSED`, since only the daemon moves a task there.

**Errors.** An unknown task, or a task id that is not one, is the new `error_code::TASK_NOT_FOUND`, -32003. A move the table refuses, or one that `may_move` leaves to the daemon, is `TASK_TRANSITION_REFUSED`, -32004, whose data names the current and the requested state. An unknown daemon, an empty repository, agent or workspace, and an update that names neither a state nor a workspace are invalid params. Sessions need the new `Permission::ManageTasks`, which every session holds until M2.

## Consequences

Issues #54 and #55 build on `task/list` and `task/create`, and the VM test creates a task, moves it, sees a refused move and reads the row. The first version let a client make every move the table allows. The daemon now reports running, waiting, review and the landing with `task/report` under ADR 0065, which checks that a daemon reports only its own tasks. A client could misstate what a task is doing to every other client of the tenant, while landing never read the task state, so no move got around the signature. The amendment leaves the client the three changes above. A test or tool that walks a task through its states does it through the task's daemon. The Playwright helper `move()` in `apps/web/e2e/tasks.ts` sends `task/report` from the fake daemon, and the NixOS VM test runs a turn of the fake agent to reach `review`.

`task/changed` reaches subscribers on the replica that stored the change. A router across replicas publishes it as ADR 0051 plans for daemon messages, and a deployment runs one replica until M5.

Task changes other than the move to `landed` are not audited. The `landed` event uses the `task` subject kind and the `landed` action that the audit log of ADR 0038 already had. A landing whose report is lost, such as while the daemon is disconnected, leaves the task `landing` with no event, and the user can only return it to `review` or fail it. A task stores no prompt, title, thread or branch. The prompt goes to the daemon as the first turn, and the sidebar's branch and pull request state arrive with the issues that produce them.

The protocol gains `TaskId`, `TaskState`, `Task`, `TaskCreateParams`, `TaskListParams`, `TaskListResult`, `TaskUpdateParams`, `TaskChanged`, `TaskTransitionRefused`, `Direction::CoordinatorToClient` and two error codes, and `just codegen` carries them into `packages/protocol`. `packages/client` gains `errorCode.taskNotFound` and `errorCode.taskTransitionRefused`, and its incoming notification type admits `coordinator_to_client` methods. The amendment adds `TaskLanded` and the `landed` field of `TaskReport`.
