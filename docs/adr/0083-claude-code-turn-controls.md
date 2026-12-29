# 0083. Claude Code turn controls

- Status: Accepted
- Date: 2026-12-29

## Context

[ADR 0060](0060-client-settings.md) adds `harness/list` and the optional `model`, `thinking` and `mode` members of `TurnStartParams`. For Claude Code it leaves three checks to issue #142. No method of the binary lists models, so the daemon carries the list for the pinned version. The daemon reports no thinking levels until a control is confirmed, and Plan only takes the planning value of `--permission-mode` once the pinned binary is shown to accept it. The repository shows no way to change the model or the mode inside a running stream-json session, so the daemon restarts `claude` with `--resume` between turns when a turn changes one. [ADR 0080](0080-harness-list-and-codex-turn-controls.md) built these pieces for Codex. It left Claude Code with no models, levels or modes, and its adapter refuses a turn that names one.

Running the pinned `claude` 2.1.356 for this record shows the following. Each run had an empty `HOME`, no account and one user line on stream-json input.

- **Help text.** `--model <model>` takes an alias such as `fable`, `opus` or `sonnet`, or a model's full name. `--effort <level>` sets the effort level of the session and lists `low`, `medium`, `high`, `xhigh` and `max`. `--disallowedTools` takes a comma or space separated list of tools to deny. `--permission-mode` lists `plan` among its choices.
- **Models.** Without `--model` the `init` line reports `claude-opus-5-6`. The aliases `fable`, `opus`, `sonnet` and `haiku` are reported as `claude-fable-5-2`, `claude-opus-5-6`, `claude-sonnet-5-6` and `claude-haiku-5-5`. An unknown name is reported as given, and standard error carries `[claude-code:unrecognized_model]`.
- **Effort.** The `init` line has no effort member. Its `per_turn_effort_active` is true for each of the four models and false for an unknown name. An unknown `--effort` value prints a warning that names the five values and says the default effort is used.
- **Plan.** With `--permission-mode plan` the `init` line reports `plan`. Its tools hold `Write`, `Edit` and `NotebookEdit`, and neither `MultiEdit` nor `ExitPlanMode`. `--disallowedTools=Write,Edit,MultiEdit,NotebookEdit,ExitPlanMode` removes the three, and the two names the binary lacks raise no error.
- **Forms.** `--model=sonnet`, `--effort=max` and `--disallowedTools=...` are each accepted as one argument.

Without an account every turn ends with `terminal_reason` `api_error`. Whether the model and the effort reach the vendor was not observed, nor which effort is the default, nor whether every model takes every level. It was also not observed whether plan mode asks the prompt tool before a file change or refuses the change itself.

No other project's source was studied for this record, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Harness list.** Claude Code reports four models. Each id is the full name the `init` line reports, so the composer can match the thread's model against the list. They are `claude-fable-5-2` named Fable 5.2, `claude-opus-5-6` named Opus 5.6, `claude-sonnet-5-6` named Sonnet 5.6, and `claude-haiku-5-5` named Haiku 5.5. `claude-opus-5-6` is the default and none is hidden. Each model has the five levels of `--effort`, whose id and name are the value. No model names a default level, since the binary reports none. The harness reports the modes `build` and `plan`. The list is a constant of `crates/angelia-daemon/src/agent/claude.rs`, and a bump of the pinned version checks it again.

**Checking a turn.** The adapter refuses with invalid params a turn whose `model` is not one of the four ids, or whose `thinking` is not one of the five levels. No value from a client reaches the command line unchecked, and an alias is refused, since the thread records the full name.

**Flags.** A process starts with `--permission-mode manual` in the default mode or `--permission-mode plan` in Plan only. It adds `--model=<id>` and `--effort=<level>` when the task chose them. Each flag with a value is one argument, so a value is never read as a flag. A Plan only process also starts with `--disallowedTools=Write,Edit,MultiEdit,NotebookEdit,ExitPlanMode`. The first four change files and `ExitPlanMode` would leave the planning mode within the session. The list names the two tools the pinned binary lacks, so a later version that adds them gets no new way out of Plan only.

**Restart between turns.** The adapter keeps the model, level and mode the task chose last, and a turn that leaves a member out keeps the earlier choice, as the Codex adapter does. Each process remembers the choice it started with. A turn whose choice differs from that of the idle process stops it with `AgentStop::Restart`, which reports no task state. The adapter waits for the old process's reader to finish, so the end of the old process cannot end the new turn, and starts a new process with `--resume`. A build turn and a turn that names no mode share a process, since both run in the default mode. A process that already exited is replaced the same way. The choice is kept once a process runs in it, so a start that fails leaves the earlier choice. Each turn records the chosen model, or the model of the last `init` line, and the chosen level and mode. The thread takes the latest of each, as ADR 0080 decides.

**Plan only.** A Plan only turn never runs in the default mode, and three checks hold that.

1. The process starts with `--permission-mode plan` and without the tools above.
2. The permission prompt tool declines a call of those tools without asking. It records an `approval` item that is `completed`, with the prompt it would have shown and the decision `deny` in the scope `once`. It sends `approval/declined` with the reason `plan_only` and calls neither `rule/match` nor `approval/request`, and the task does not move to `waiting`. This is the Plan only denial of ADR 0080, so the coordinator audits it as `approval_rejected` by the daemon.
3. When the `init` line of a Plan only turn reports a `permissionMode` other than `plan`, the adapter sends SIGINT and fails the turn with an error that names the reported mode.

Commands and other prompts still reach the user, as they do on Codex.

**Fake agent.** `angelia-fake-agent` reads `--permission-mode` into the variable `permission_mode`, reporting `manual` as `default` as the pinned binary does, and `--effort` into `effort`. It accepts `--disallowedTools`. The new fixture `claude/plan-only` runs a Plan only turn whose `Write` the daemon declines.

**Amendments.** This record amends three records. ADR 0060 records the check in its Claude Code column and its decisions. In [ADR 0070](0070-claude-code-sessions.md) the process takes the flags of its choice, and Plan only no longer waits. In ADR 0080 this record supersedes the paragraph on Claude Code.

## Consequences

`harness/list` reports Claude Code with models, levels and both modes, so the composer shows all three controls for it. The protocol does not change. A change of model, level or mode costs a process start, which ADR 0060 expects, and the next turn resumes the session. Whether `--resume` in print mode keeps the session id stays open under ADR 0070, and the adapter follows the id the last line reported either way.

The list of models and levels is fixed for the pinned version. A model the account cannot use, or a level a model does not take, fails its turn with the vendor's error, as a Codex level does under ADR 0080. No level is marked as the default, so the composer marks none, and a turn that names no level runs at the binary's own default.

Claude Code has no sandbox before M3. A command the user allows in Plan only can still write, and only the user's answer stands between the command and the workspace. On Codex the read-only sandbox stops it. The disallowed tools, the declined prompt and the check of the `init` line hold whether or not plan mode asks before a file change. A vendor bump re-checks with an account whether the model and effort reach the vendor, which effort is the default, which levels each model takes, and how plan mode treats a file change.
