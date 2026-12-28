# 0077. Chat messages, tool cards and thinking blocks

- Status: Accepted
- Date: 2026-12-28

## Context

Issue #56 renders the messages of a task, one-line tool cards with a status and an expand and collapse, and thinking blocks with a visibility toggle. Each tool state needs its own token color, the cards must open and close from the keyboard, and the thinking toggle must be a command of the registry. The tests run in Playwright with fixtures of the fake agent.

[ADR 0026](0026-chat-surface.md) lists tool cards, inline diffs in edit cards and a toggle for thinking blocks in the first slice, and requires a renderer and a fake agent fixture for each Item type. [ADR 0060](0060-client-settings.md) makes the toggle the `thinking_blocks` setting of the user, on by default with each block folded until opened, and opens a failed tool card by itself unless `open_failed_tools` is off. The coordinator does not store settings of the user yet, since the issue that builds that storage has not landed. [ADR 0059](0059-interface-design.md) gives thinking blocks the `thinking` token, and the Main mockup draws a tool card as one row with a status icon, the tool in bold and its target in muted text.

[ADR 0070](0070-claude-code-sessions.md) keeps each thread in the daemon's memory. `thread/read` returns it, and every client of the tenant receives `turn/started`, `turn/completed`, `item/started`, `item/updated` and `item/delta` under `routing.thread`, which is the task id under [ADR 0068](0068-task-creation-flow.md). `item/delta` appends text to a message or thinking item and to the output of a tool call.

The browser tests of [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md) run a real coordinator with a stand-in daemon written in TypeScript. They cannot run the daemon itself, since a turn needs a task environment and the `web-e2e` check builds no Nix shell. The daemon's own tests replay the fake agent's Claude fixtures through the Claude adapter and check the items it records.

## Decision

**Holding the thread.** `applyThreadEvent` in `@angelia/client` folds one turn or item notification into a thread and returns a new thread. A turn notification keeps the items the thread holds, an item notification replaces the item with its id or appends it, and a delta grows the item it names. `apps/web/src/threads.ts` registers `thread/read` as a subscription of the protocol client while a task's page is open, so the read runs again after each reconnect, and forgets the thread when the page closes. It applies a notification only to a thread whose first read has answered. The daemon sends the answer and the notifications over one connection in order, so a notification that came before the answer is already in it.

**Messages.** A user message shows the chevron icon in `accent_text` beside its text, and an agent message is plain text. Both keep their line breaks. Neither renders Markdown yet, since a Markdown renderer is a new dependency under [ADR 0002](0002-license-split.md) and needs a decision of its own.

**Cards.** Every other item is a card on `layer_1` with a one-line head. The head shows the status icon, the status in words for assistive technology, the tool in bold and its target in the code face. A card with something to show has a head that is a button with `aria-expanded`, so Enter and Space open and close it as they do any button and Tab moves between cards.

| Status | Icon | Token | Words |
| --- | --- | --- | --- |
| `pending` | dot | `warning` | Waiting |
| `in_progress` | run | `accent_text` | Running |
| `completed` | check | `success` | Done |
| `failed` | x | `danger` | Failed |

1. **Tool call.** The head shows the tool name, the title and a non-zero exit code, and the body shows the output. A failed card opens by itself, since `open_failed_tools` defaults to on, and stays open until the user closes it.
2. **Diff.** The head shows Add, Delete or Edit, the paths and the counts of added and removed lines. The body shows each file's patch with added lines on `added` and removed lines on `removed`, open by default as `inline_diffs` requires. Issue #57 adds syntax highlighting through the viewer of [ADR 0049](0049-diff-viewer-library.md).
3. **Plan.** The head counts the completed entries and the body lists them. Issue #57 turns it into the todo tree.
4. **Approval and question.** The head names the approval and its target with the chosen answer, or the first question. Issue #58 builds the dock and the form.
5. **Unknown kind.** A card that says the client cannot show the item.

A failed turn ends with its error in `danger`, an interrupted turn says so, and a turn in progress shows Working.

**Thinking.** A thinking block is a card whose icon is the thinking icon and whose head, body and left border take the `thinking` token. It starts folded. A redacted block, whose text is empty, shows a head alone. The command `thinking.toggle` in the group `Chat`, with the shortcut `Alt+H`, shows or hides every thinking block. The chat registers it while a task's page is open. Until the coordinator stores settings of the user, the choice is kept in `localStorage` under `angelia.thinking_blocks` as a boolean, as details mode is kept under ADR 0048.

**Browser fixtures.** `apps/web/e2e/threads/` holds the thread that the Claude adapter records for three fake agent fixtures, which are `text-turn`, `bash-approval` with its allow branch and `write-edit` with both edits allowed. A daemon test runs each fixture through the adapter and compares the thread with the file, and with `ANGELIA_WRITE_THREADS` set it writes the file. The stand-in daemon of `apps/web/e2e/chat.spec.ts` answers `thread/read` with them and pushes notifications on the task's thread for the live cases.

## Consequences

The client renders every Item kind of the protocol, so the cards of #57 and #58 replace bodies and heads without changing how the thread is held. `apps/web/e2e/chat.spec.ts` checks the four status colors against the theme's tokens, the cards from the keyboard, the thinking command and its stored choice, and the growth of output and text by deltas.

A change to the Claude adapter's items fails the daemon test until the files are written again, so the browser tests cannot drift from what the daemon records. The `rust-nextest` check reads the files through its own source, which adds `apps/web/e2e/threads` to the Cargo sources, so a change to them rebuilds no program. The fixtures cover Claude Code alone, since the Codex adapter records the same item kinds through the same recorder.

The issue that stores settings of the user carries `angelia.thinking_blocks` to the account in the migration of ADR 0060, beside `details`, and then removes it from the device. The task's fields, which the page showed before the chat, now show below it in details mode only.

Agent messages show as text until a Markdown renderer is chosen. Headless Chromium under Playwright delivers `Alt+H` to the page. Whether Firefox on Windows and Linux gives it to its Help menu first was not checked, as ADR 0059 records for `Alt+D`.
