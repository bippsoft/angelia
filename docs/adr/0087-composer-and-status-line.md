# 0087. Composer and status line

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, the model menu, the thinking level and the Build and Plan only switch under ADR 0092

## Context

Issue #59 builds the status line and the composer. [ADR 0026](0026-chat-surface.md) puts a status line showing model, branch, context use and cost, and a composer with history search, in the first slice. [ADR 0059](0059-interface-design.md) moves context use and cost to the inspector footer, leaves the model, the branch or change id and the environment alert on the status line, and draws the composer in the Main mockup as one field over a row of controls. [ADR 0060](0060-client-settings.md) sends a prompt with Enter and breaks the line with Shift+Enter under the default `send_with`, and has the composer handle Enter itself, since the registry ignores unmodified keys in a text field. Issue #143 adds the model menu, the thinking level and the Build and Plan only switch that [ADR 0080](0080-harness-list-and-codex-turn-controls.md) makes possible, so this issue leaves them out.

The protocol already carries what the status line needs, apart from the branch. Each `Turn` has an optional `model` and an optional `usage`, and `turn/started` and `turn/completed` carry the whole turn. `Usage` holds the turn's tokens, `context_tokens`, `context_window` and `cost_usd`. The Claude adapter reports the cost of each turn alone, as the difference of the session totals, and the context window, but no `context_tokens`. The Codex adapter reports `context_tokens` and the window, but no cost. A `Task` names no branch, and [ADR 0057](0057-task-workspaces.md) checks a git workspace out with `--detach`, so the task has no branch to show. A jj workspace has a change id, which no message reports yet.

The coordinator stores no settings of the user yet, and no record keeps the prompts a user sent. A prompt that reached the agent shows in the thread as a `user_message` item, but `thread/read` runs only for the open task.

This record was written from this repository alone. No other project's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Placement.** The composer is the last part of a task's page, below the chat and the approval dock of #58. It is a card on `layer_1` that stays at the foot of the view while the chat scrolls. Its field is a text area that grows to eight rows. A row below it holds the history search button on the left and the actions on the right. The controls of #143 take their place in that row before Stop and Send, and `turnParams` in `@angelia/client` is the one function that builds the params of a prompt, so #143 adds `model`, `thinking` and `mode` there.

**Sending.** Enter sends and Shift+Enter breaks the line, which is the default `send_with` of ADR 0060. The composer applies the stored value once the settings of the user reach the client. A prompt is a `turn/start` to the task's daemon on the task's thread, with the text and the task's agent. The first turn of a task must name the agent and a later one ignores it, so every turn names it. The composer takes a prompt only while the task is `running`, `waiting` or `review`. Before the agent starts, the task creation flow of [ADR 0068](0068-task-creation-flow.md) sends the first prompt, and a task that is landing, landed, failed or archived has no agent to take one. Nothing is sent while a turn is in progress or while a send waits for its answer. A refused prompt stays in the field with the reason above it.

**Stopping.** While a turn is in progress the composer shows Stop, which sends `turn/interrupt` for that turn. The daemon then ends the turn as interrupted.

**History.** The history is the user's prompts in the open thread, newest first, followed by the prompts this device sent. The device keeps each user's prompts in `localStorage` under `angelia.prompt_history.<user id>` as a JSON array of strings, newest first and at most 100. A prompt sent again moves to the front. Every end of the session removes the history of every user, whether the user logs out or the connection closes because the session expired, was logged out elsewhere or was refused. The history is no setting of ADR 0060, so it has no scope there and takes no part in the migration.

1. **Recall.** ArrowUp on the first line of an empty field, or of a recalled prompt, puts the next older prompt in the field. ArrowDown on the last line of a recalled prompt moves to the newer one, and past the newest it restores the draft the walk started from. Typing ends the walk.
2. **Search.** `composer.history` opens a search field over the composer. It lists the first eight prompts that hold every word of the query, ignoring case, in the order of the history. The arrow keys move the choice, Enter puts the chosen prompt in the composer to edit without sending it, and Escape closes the search.

**Commands.** The composer registers three commands in the group `Chat` while a task's page is open. Alt+S stops a turn, since Option with a period on a Mac gives a character the registry does not map back to its key.

| Command | Shortcut | Action |
| --- | --- | --- |
| `composer.focus` | `Alt+C` | Moves focus to the composer |
| `composer.history` | `Alt+P` | Opens the history search |
| `composer.interrupt` | `Alt+S` | Stops the turn in progress |

**Status line.** `StatusLine` moves from `shell.tsx` to `status-line.tsx`. Its first segment shows the model of the latest turn that names one, then the thread's model, then the task's agent until a turn reports a model. The environment segment of [ADR 0073](0073-environment-status-in-the-client.md) follows. No segment shows a branch or a change id until the protocol reports one. The status line registers no command.

**Context use and cost.** The inspector footer shows them as ADR 0059 places them, such as `Context 38% · $0.42`. Context use is `context_tokens` over `context_window` of the latest turn that reports both, rounded to a whole percent. Cost is the sum of `cost_usd` over every turn that reports one, in dollars to the cent, and a cost under half a cent shows as `<$0.01`. A part the agent never reported is left out, and with neither the footer says so. While the inspector is on its rail the status line shows the same segment, so the numbers stay in sight in a narrow window.

**Updates.** `threadStatus` in `@angelia/client` derives the model, the turn in progress, context use and cost from the thread that `apps/web/src/threads.ts` holds. Each turn notification gives a new thread, so every segment changes with the notification that changed it and no other request is made.

## Consequences

A Claude Code task shows its cost and no context use, and a Codex task shows context use and no cost, since each adapter reports only one of the two. The sum of the turn costs matches the session total that Claude Code reports, because the adapter splits that total into turns.

The device keeps the prompts it sent as plain text in `localStorage` while the session lasts. A page that closes before its session ends leaves them until the next page of that browser profile finds the session ended, and the key per user keeps one user's history out of another's composer meanwhile. The history holds the open thread's prompts and this device's prompts, so a prompt sent from another device to another task does not appear until that task is opened.

The composer departs from the Main mockup. It has no attachments, no file mention and no dictation, which are the open proposals [#126](https://github.com/bippsoft/angelia/issues/126) and [#127](https://github.com/bippsoft/angelia/issues/127), and no model menu, thinking level or Build and Plan only switch, which #143 adds. Issue #143 added the three before Stop and Send, and `composer.mode` on `Alt+M`, under [ADR 0092](0092-composer-controls-and-models-and-agents.md). Its field is a text area where the mockup draws a one-line input, and it adds a history search button and a Stop button that the mockup does not draw.

This record amends ADR 0059, whose first build showed the task's agent in place of the model and an empty inspector footer, and [ADR 0026](0026-chat-surface.md), whose status line and composer now take this form. The branch segment of ADR 0026 waits for a message that reports the branch or change id of a workspace.
