# 0058. Session sidebar

- Status: Accepted
- Date: 2026-12-24
- Amended: 2026-12-26, task state icons and the unread mark under ADR 0059
- Amended: 2026-12-28, environment status and the attention of a pending `.envrc` approval under ADR 0073
- Amended: 2026-12-28, ties in creation time sort by id descending, after #167
- Amended: 2027-01-02, the test moves tasks through the fake daemon, since ADR 0054 leaves those moves to the task's daemon

## Context

Issue #54 adds the session sidebar of [ADR 0025](0025-frontend-stack.md). Each row shows whether its session needs the user, rows update live, sessions waiting on an approval are marked, and the keyboard moves between sessions. The issue also lists unread state, branch, pull request state and environment status.

[ADR 0054](0054-tasks-and-their-lifecycle.md) gives the client `task/list` with `subscribe` and the `task/changed` notification. A listing and a change can cross, and two changes can arrive out of commit order, so a client keeps the copy with the higher revision. A task stores no title, prompt, branch or pull request. Issue #55 adds task creation to the sidebar and issue #61 adds environment status beside each row.

The desktop app of [ADR 0053](0053-desktop-app.md) embeds the same build and reaches the coordinator through its own fetch and `Connect` functions, so the sidebar can rely on the protocol client and the router and on nothing that only a browser origin provides.

## Decision

**Rows.** The sidebar lists every task of the tenant that is not archived, newest first by creation time. Tasks created in the same millisecond sort by id descending, and since task ids are UUIDv7, ordered by creation, the newer task still comes first. A row shows the icon of the task's state, the repository, the agent and the state's label. The repository names the row until tasks carry a prompt or a title. An archived task leaves the sidebar, and its address still opens it.

**Data.** `apps/web/src/tasks.ts` registers `task/list` with `subscribe: true` as a subscription of the protocol client, after the `account/session` subscription, and reads `task/changed` with `client.on`. Both feed `mergeTasks` in `@angelia/client`, which replaces a held task only with a higher revision. A listing removes no task, since the coordinator deletes none. The client replays the subscription after every reconnect, so a change made while the page was disconnected arrives with the next listing. Logging out forgets every task.

**Attention.** `needsUser` in `@angelia/client` holds for `waiting` and `review`. A waiting task shows the alert icon and the label `Waiting on you`, which covers an approval and an agent question alike, since the task state does not tell them apart. A task in review shows `Ready for review`. Both rows carry `data-attention` and the warning color, and the sidebar heading counts them. A failed task shows the danger color and is not counted, since M1 offers the user nothing to do with it except archive it. Under [ADR 0073](0073-environment-status-in-the-client.md), a task whose `.envrc` waits for approval also needs the user, so its row carries `data-attention`, the heading counts it and `sidebar.attention` stops at it.

**Unread.** The page decides what is unread. The first listing after a page load or a login is the baseline. A task whose revision is higher than the revision the user last had open is unread, which includes a task created after the baseline. Opening a task marks it read, and a change to the open task is read as it arrives. The state lives in the page's memory, so a reload starts a new baseline. Keeping it across reloads and devices would need a coordinator method that records what each user has read.

**Opening a task.** The shell gains the route `/tasks/$taskId`, which shows the task's state, agent, daemon, workspace, revision and change time until the chat surface takes the screen over. The open task lives in the address, so a reload and the back button keep it.

**Commands.** The shell registers three commands in the group `Sidebar` while it is mounted, so they stay while Settings replaces the session list.

| Command | Shortcut | Action |
| --- | --- | --- |
| `sidebar.next` | `Alt+J` | Opens the row below the open one, or the first row |
| `sidebar.previous` | `Alt+K` | Opens the row above the open one, or the last row |
| `sidebar.attention` | `Alt+A` | Opens the next row that needs the user, wrapping at the end |

Next and previous stop at the ends. The commands read the tasks when they run, so they register once and keep their place in the shortcut list. The registry applies modified shortcuts inside text fields, where `Alt` with an arrow key moves the caret by paragraph on macOS, so the bindings use letters. They avoid the browser's own combinations, as the defaults of [ADR 0048](0048-token-themes-glyph-sets-and-command-registry.md) do.

**Icons.** Each state shows the icon [ADR 0059](0059-interface-design.md) assigns it, which is the dot for created and preparing, run, alert, eye, up, check and x. That record gives archived no icon, so an archived task opened by its address shows the dot. The unread mark is an 8 px square in the accent color, with the text `unread` for assistive technology. This record first drew the rows with glyphs from the sets of ADR 0048, and issue #120 moved them to the icons.

**Later fields.** Branch and pull request state arrive with the issues that produce them, as ADR 0054 records. Task creation arrived with #55 inside this sidebar. Environment status arrived with #61, and each row shows the environment icon in the color of its phase under ADR 0073.

**Tests.** `apps/web/e2e/tasks.ts` logs in as the owner over HTTP, enrolls a daemon with a join token and opens a second protocol client from Node with the session token as a bearer. It creates and archives tasks with `task/create` and `task/update`. The fake daemon of `apps/web/e2e/daemon.ts` makes every other move with `task/report`, and the test connects it again after the coordinator restarts. `apps/web/e2e/sidebar.spec.ts` covers live rows, attention, a coordinator restart, archiving, the three commands, unread marks and a reload of an open task in the `web-e2e` check. The unit tests of `mergeTasks` and `needsUser` run in the `web-test` check.

## Consequences

A new task or a moved one appears in every open client of the tenant on the coordinator's replica without a reload, and the higher revision wins however the copies arrive. The sidebar adds no dependency and no browser API, so the desktop app shows it unchanged.

Unread marks are lost on a reload and differ between a user's devices until the coordinator records reads. Rows are named by their repository, so two tasks on one repository differ only by agent and state until a task carries a prompt or a title.

The shortcut list gains a fourth table. A later screen that binds `Alt+J`, `Alt+K` or `Alt+A` fails to register while the sidebar is mounted, as ADR 0048 intends.
