# 0080. Harness list and Codex turn controls

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, the Claude Code paragraph superseded by ADR 0083

## Context

[ADR 0060](0060-client-settings.md) adds `harness/list`, which reports each harness with its models and the thinking levels each model advertises, and three optional members of `TurnStartParams`, which are `model`, `thinking` and `mode`. It makes Plan only a read-only run of the harness in which the daemon denies every file change without asking, and it requires that denial to be recorded as an approval item and written to the audit log, as [ADR 0019](0019-agent-permissions-and-approval-rules.md) requires of an answer by a rule. [ADR 0071](0071-codex-adapter.md) says that once a turn carries a mode, the Codex adapter sends the `readOnly` sandbox policy with the turn and denies file change approvals without asking.

Issue #141 builds these pieces for Codex. Issue #142 builds the Claude Code controls next, and issue #40 builds the approval rules of [ADR 0081](0081-approval-rules-on-the-coordinator.md), whose `approval/report` carries the answers a user gave. Four questions are left open by those records.

- **Where the models come from.** `model/list` is a request to a running App Server, while a client can ask `harness/list` before any task has one.
- **Which Codex id is the model id.** A model in `model/list` carries both `id` and `model`, and the stable schema of `codex` 0.179.0 describes neither.
- **How a turn leaves Plan only.** The schema describes `sandboxPolicy`, `model` and `effort` of `turn/start` as overrides for this turn and subsequent turns.
- **How a denial reaches the audit log.** The audit log lives in the coordinator under [ADR 0038](0038-audit-log-schema-and-api.md), and `approval/report` of ADR 0081 reports only an answer that a user gave through the coordinator.

This record was written from the committed schema, the fixtures and this repository. No other project's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Harness list.** `angelia_protocol::harness` holds `HarnessListParams`, `HarnessListResult`, `Harness`, `HarnessModel` and `ThinkingLevel`. A harness names its `agent`, which is the name the first `turn/start` of a task takes, a display `name`, whether it is `ready` and why not, its `models` and its `modes`. A model has an `id`, a `name`, an optional `description`, whether it is the harness's `default`, whether the harness marks it `hidden`, its `levels` and its `default_level`. A level has an `id`, a `name` and an optional `description`. `Mode`, with the values `build` and `plan`, lives in `angelia_protocol::session`, since `TurnStartParams`, `Turn` and `Thread` carry it. An empty `models`, `levels` or `modes` means the harness takes no such member, and the composer shows no control for it.

**Codex models.** The daemon answers `harness/list` by starting `codex app-server` for no task through `Supervisor::probe`, in `harness` under its state directory. The probe applies the refusal rules of [ADR 0065](0065-agent-process-supervision.md), runs the binary of the agent directory, removes the daemon's own variables, and reports nothing to the coordinator. It sends `initialize` as the adapter does, then `initialized`, then `model/list` with `includeHidden`, and follows `nextCursor` for at most 16 pages. The process is killed once the list is read. The daemon waits 20 s for the answer, which leaves time inside the 30 s a client waits under [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md). It keeps a list it read for 10 minutes, and concurrent requests wait for one probe. A probe that fails reports Codex as not ready, with the error, no models and both modes.

**Model and level ids.** A model's id is its Codex `model`, since that is the value `thread/start` reports and the adapter records on each turn, so the composer can match the thread's model against the list. Its name is `displayName`, and an empty `description` is left out. Each `supportedReasoningEfforts` entry becomes a level whose id and name are its `reasoningEffort`, and `defaultReasoningEffort` is the default level, as ADR 0060 decides.

**Claude Code.** [ADR 0083](0083-claude-code-turn-controls.md) supersedes this paragraph, and Claude Code now reports its models, levels and modes. Until issue #142 confirms the controls for the pinned `claude`, Claude Code reports no models, no levels and no modes, and it is ready when its binary is in the agent directory. Its adapter refuses a turn that names `model`, `thinking` or the mode `plan` with invalid params, so a client that ignores the list never gets a default-mode turn in place of Plan only.

**Turns.** The adapter trait takes the whole `TurnStartParams`. The Codex adapter keeps the model, effort and mode the task chose last, and a turn that leaves a member out keeps the earlier choice. Every turn sends the chosen `model` and `effort`, also to a process that resumed the thread. A Plan only turn sends the `readOnly` sandbox policy. A build turn sends the `workspaceWrite` policy when the last policy the process received was `readOnly`, and otherwise sends none, so the thread's own sandbox holds as ADR 0071 decides. The choice is kept only once Codex accepts the turn. The recorder stores `thinking` and `mode` on each `Turn` and the latest of each on the `Thread`, beside the existing `model`, so `thread/read` shows the task's current choice. A Codex thread reports its starting effort as `reasoningEffort`, which the adapter records until a turn names another.

**Plan only denials.** While a Plan only turn runs, the adapter answers each `item/fileChange/requestApproval` with `decline` at once and sends no `approval/request`. It records an `approval` item that is `completed`, with the prompt it would have shown and the decision `decline` in the scope `once`. The task does not move to `waiting`. Command approvals still reach the user, since the read-only sandbox already keeps a command from writing.

**Declined approvals.** A new notification, `approval/declined`, goes from daemon to coordinator with `ApprovalDeclined`, which names the `task`, the approval `item` and a `reason`. The reason is a snake_case enum whose one value is `plan_only`, and a later rule that declines without asking adds its own value. The daemon sends the notice for each Plan only denial and calls neither `rule/match` nor `approval/request` for it. The coordinator drops a notice whose task is not a task of the sending daemon, as it drops an `approval/report`, and otherwise appends `approval_rejected` with the daemon as the actor and the approval as the subject. It stores no rule, since no user answered. [ADR 0081](0081-approval-rules-on-the-coordinator.md) writes the same action and subject for a user's rejection that arrives with `approval/report`, with the user as the actor, so the actor tells a Plan only denial apart from a user's answer. A separate notification keeps `approval/report` for answers the coordinator saw pass, whose user it takes from its own record, and keeps a daemon from writing an event in a user's name.

**Amendment.** This record amends ADR 0071, whose `turn/start` set no policy of its own. A turn now sends the sandbox policy of its mode as described under Turns.

## Consequences

The protocol gains `harness/list`, `approval/declined`, `Mode`, the harness types, `ApprovalDeclined`, `DeclineReason`, three members of `TurnStartParams`, and `thinking` and `mode` on `Turn` and `Thread`. `just codegen` carries them into `packages/protocol`. The fake agent gains the Codex fixtures `model-list` and `plan-only`.

A daemon starts one extra `codex app-server` at most every 10 minutes while clients ask for harnesses. A change of the account's models shows within that time. The App Server of the probe starts with no thread, and whether the pinned binary reaches the vendor for `model/list` was not observed, since no test here has an account.

The adapter does not check a level against the list, and Codex answers a level the model does not advertise. Plan only on Codex runs under the read-only sandbox and not Codex's own plan mode, as ADR 0060 records. Whether `workspaceWrite` without `writableRoots` gives the same access as the `workspace-write` mode of `thread/start` was not observed on the pinned binary, and the fixtures assume it does.

A notice sent while the daemon has no connection is lost, as a `signing/report` is, and the approval item in the thread still shows the denial. The audit log tells a daemon's denial from a user's by the actor, while an approval item in the thread does not yet say which of them answered it.
