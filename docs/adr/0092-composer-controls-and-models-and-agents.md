# 0092. Composer controls and the Models and agents section

- Status: Accepted
- Date: 2026-12-29

## Context

Issue #143 builds the composer's Build and Plan only switch, model menu and thinking level, and the Models and agents section of Settings. [ADR 0060](0060-client-settings.md) decides how they behave. The composer shows a control only where `harness/list` reports it, lists the levels of the selected model by the harness's ids and names with the model's default marked, and keeps a level across a change of model only when the new model advertises it. The first turn of a new task takes its model, level and mode from `new_task_model`, `new_task_thinking` and `new_task_mode`, and the menu lists the models `composer_models` keeps. [ADR 0080](0080-harness-list-and-codex-turn-controls.md) and [ADR 0083](0083-claude-code-turn-controls.md) make the daemon report Codex and Claude Code with models, levels and both modes. An ACP agent reports none until its own record. [ADR 0087](0087-composer-and-status-line.md) left the controls a place before Stop and Send and left `turnParams` in `@angelia/client` as the one function that builds a prompt's params.

Three facts shape the build.

- **No settings of the user are stored yet.** The coordinator's `settings/read` and `settings/update` belong to #137, which has not landed, and the device store with the migration belongs to #138. [ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) met the same gap for `thinking_blocks` by keeping it in `localStorage` until the per-user storage lands.
- **The first turn is sent by the task creation flow.** Under [ADR 0068](0068-task-creation-flow.md) the agent step of the preparation sends the first `turn/start`, and the composer opens only once the agent runs.
- **The mockups split the defaults.** `docs/design/mockups/SettingsModels.dc.html` draws Agent and Model for new tasks, the harness rows and the models of the composer menu. `SettingsChat.dc.html` draws Thinking for new tasks as Off, Low, Medium and High, and Mode for new tasks. ADR 0060 made Thinking for new tasks a choice of a harness, a model and a level of that model, and the Chat section is #139.

This record was written from this repository and its mockups alone. No other project's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Harness lists in the client.** `apps/web/src/harnesses.ts` asks each daemon for `harness/list` once per session and keeps the answer, since the daemon keeps its own list for 10 minutes. A daemon that answers method not found reports no harness, so its tasks get no controls and no `model`, `thinking` or `mode`. A failed request also gives no controls. Logging out forgets every answer, and List again in Models and agents asks each connected daemon again.

**Composer.** The bar shows the Build and Plan only switch, then the model menu, then the thinking level, before Stop and Send. Each one shows only when the task's harness reports modes, models or levels for the model in use. The menu lists the models of the task's own harness under its name, since the first turn fixes a task's harness, and it keeps the model the task runs on when `composer_models` leaves it out. The model shown is the one the user picked in this composer, else the latest the thread records, else the harness's default. The levels are those of that model, and the model's default carries `(default)`. A model that names no default and a thread that records no level show Harness default, as Claude Code does under ADR 0083.

A prompt's `turn/start` carries a member only when the user picked it in this composer, the harness reports it for the task, and it differs from what the thread records. A member the user left alone holds on the daemon from the turn before, and a Claude Code process is not restarted for a choice it already runs with. The pick stays in the composer while the task's page is open.

`composer.mode` in the group `Chat` switches between Build and Plan only on `Alt+M`, while the composer takes prompts and the harness offers Plan only.

**First turn.** The task creation flow asks the task's daemon for `harness/list` when it records the task, so the answer usually waits by the time the agent step runs. The agent step takes the task's harness from that answer and applies the defaults as ADR 0060 decides. A stored model applies when the harness still lists it. A stored level applies only to the same harness and model, and otherwise the turn takes the model's default level, or none when the model names no default. A stored mode applies when the harness reports it. A failed listing sends the first turn with none of the three. `prepare` in `@angelia/client` takes the choice from a function the page passes, so the flow stays free of the page's stores.

**Models and agents.** Settings gains the section at `/settings/models`, listed below Appearance.

- **New tasks.** Agent, Model, Thinking and Mode. Agent lists the agents of ADR 0032 and every harness a daemon reports, and the new task form preselects it. Model lists every model of every harness, grouped by harness. Thinking lists the levels of the chosen model with its default marked, and it shows once a model is chosen, since `new_task_thinking` names its model. Choosing another model keeps the level when the new model advertises it and clears it otherwise. Mode is the Build and Plan only switch.
- **Harnesses.** One row for each harness of each connected daemon, ready or not ready with the daemon's reason, and with details on the count of models and whether it offers Plan only.
- **Models in the composer menu.** A checkbox for each model of each harness. With `composer_models` unset, every model the harness does not mark hidden is checked. The first change stores the whole list, and List every model clears the setting.

**Thinking and mode for new tasks.** Thinking for new tasks and Mode for new tasks show in Models and agents, under Model for new tasks, and the Chat section of #139 leaves them out. The level is a level of the model chosen above it, and the three rows together choose the first turn. This departs from `SettingsChat.dc.html` and from the section column of ADR 0060's table, and the keys and their values do not change.

**Storage until #137.** The five settings stay in `localStorage` under their keys with the `angelia.` prefix, as JSON, until the coordinator stores settings of the user. `new_task_agent` holds an agent name. `new_task_model` holds `{"harness": ..., "model": ...}`, where `harness` is the agent of the harness. `new_task_thinking` holds the same members and `level`. `new_task_mode` holds `"plan"`, and Build clears the key, since `build` is the default. `composer_models` holds an array of `{"harness": ..., "model": ...}`. A value of another shape reads as unset. #137 gives these members of `Settings` the same shapes, or the migration converts them. The migration of ADR 0060 treats the five keys as it treats `thinking_blocks`, so step 3 collects them and step 4 removes them.

**Adapters.** ADR 0059 asks the issue that builds each control to record any adapter that lacks it. Claude Code and Codex report all three controls under ADR 0080 and ADR 0083. An ACP agent reports none until its record checks them, so it shows none.

**Amendments.** This record amends four records. ADR 0060 shows the two rows in Models and agents and keeps the five keys on the device until #137. [ADR 0059](0059-interface-design.md) lists Models and agents in Settings and records the composer's departures from the Main mockup. ADR 0087 has the controls in its composer, and [ADR 0026](0026-chat-surface.md) records them as #143 built them.

## Consequences

Each device holds its own defaults and its own menu until #137 and #138 land, and a second device starts from the defaults of ADR 0060. The migration then carries the first device's values to the account.

A change in what a daemon reports, such as a new Codex model on the account, reaches an open page after a reload or List again. A level a harness stops advertising falls back to the model's default on the next new task, and the composer shows the model's default for a recorded level the model no longer lists.

`turn/start` has no way to return a task to the harness's own level once a turn named one. A model change that leaves the level out keeps the earlier level on the daemon. Every Claude Code model advertises the same five levels and every Codex model names a default, so neither harness reaches that case today.

The composer departs from the Main mockup. The model menu and the thinking level are native selects where the mockup draws pop-up lists, which gives keyboard and screen reader behavior without a custom list box. The menu lists the task's own harness, while the mockup lists every harness's models, and the levels are the harness's own in place of Off, Low, Medium and High, as ADR 0060 already decided. A pick made in a composer and not sent is lost when the page leaves the task.

`apps/web/e2e/composer-controls.spec.ts` checks the controls, the filter, the menu kept on the current model and the first turn's defaults with the level fallback, against the fake daemon of the Playwright tests. `packages/client/src/harness.test.ts` covers the same rules as unit tests.
