# 0084. Inline diffs and the todo tree

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, the text tokens on the diff fills of `clay-light` and `tokyo-night` in #177

## Context

Issue #57 renders the diff items of the chat with syntax highlighting and theme tokens, and the todo items as one tree block. Its steps are pending, in progress, completed or abandoned, and a long list collapses. [ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) left the diff card as plain text with added lines on `added` and removed lines on `removed`, and the plan card as a flat list with one card per item.

[ADR 0049](0049-diff-viewer-library.md) chose `react-diff-view` from 3.3.3, highlighted through an adapter over `lowlight` 3 with highlight.js grammars registered one by one. It takes the language from the file extension, renders a file with no registered language or more than 2,000 lines without highlighting, and colors the `--diff-*` custom properties and the `hljs-*` classes from the token theme. It left the packages to the issue that first renders a diff. [ADR 0059](0059-interface-design.md) gives the twenty color tokens and the icon sprite, and the Main mockup draws the plan as phases with one icon per step, a check in `success` for a finished step, the run icon for the current one and the dot for the rest.

A `TodoList` in the protocol carries entries with a text, a status, an optional `active_text` and an optional `phase`, and each update replaces the whole list. `TodoStatus` has `pending`, `in_progress` and `completed`. No agent reports an abandoned step. Claude Code's `TodoWrite` uses the same three states, and the Claude adapter of [ADR 0070](0070-claude-code-sessions.md) records each call as its own `todo_list` item. A `TaskUpdate` to `deleted` removes the task from the list the next item carries. The Codex adapter of [ADR 0071](0071-codex-adapter.md) keeps one `todo_list` item per turn and replaces its content with each plan update.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Packages.** `apps/web` depends on `react-diff-view` 3.3.3 and `lowlight` 3.3.0, both MIT, and on `highlight.js` 11.11.2, BSD-3-Clause. `highlight.js` is held to `~11.11` so the lockfile has one copy beside the one `lowlight` asks for. The packages they bring are MIT apart from `diff-match-patch`, which is Apache-2.0, so `web-licenses` needs no new exception. `apps/web/src/highlight.ts` registers fourteen grammars, which are `bash`, `css`, `go`, `ini` for INI and TOML, `javascript`, `json`, `markdown`, `nix`, `python`, `rust`, `sql`, `typescript`, `xml` for HTML, SVG and XML, and `yaml`. It maps each extension to one of them.

**Diff view.** `FileDiff` in `apps/web/src/routes/file-diff.tsx` draws each file of a diff item in the unified view, with line numbers in the gutters. It prefixes the file headers to the hunks as ADR 0049 describes. The parser reads an added or deleted file from mode lines that a `FileChange` lacks, so the kind of diff comes from the change. A muted `+` or `−` before each changed line marks it without its color. A file whose `diff` is empty, such as a binary file, says that it has no lines to show. A grammar that throws leaves the file plain.

**Colors.** The library's stylesheet is imported once, and `.file-diff` sets every one of its `--diff-*` properties to a token, so none of its own colors show. Added lines and their gutters take `added`, removed lines and their gutters take `removed`, gutter numbers take `muted` and a selection takes `selection`. The highlight.js classes take the text tokens.

| Classes | Token |
| --- | --- |
| keyword, selector tag, section, name, doctag, attr | `accent_text` |
| string, regexp, symbol, char, link, code, addition | `success` |
| number, literal, built in, type, constant, template variable, selector class and id, bullet | `warning` |
| deletion | `danger` |
| comment, quote, meta | `muted`, with comments in italics |
| title, strong | `foreground` at weight 600 |

**One plan.** `planOf` in `@angelia/client` folds every `todo_list` item of a thread, in thread order, into one plan. The chat shows it once, as one card at the latest item, and the earlier items show nothing. A step is known by its text and by how many steps of the same text come before it. A step that an earlier revision held and a later one leaves out stays in the plan, after the step it followed. It keeps `completed` if it was completed and is otherwise `abandoned`. So `abandoned` is a state of the client's plan and never of the protocol.

**Tree.** The card's head shows the todo icon in the item's status color, the completed steps out of all steps and the number abandoned. Its body shows the agent's last explanation, then the steps grouped by phase in the order each phase first appears, and steps without a phase under Other steps. A plan with no phase at all is one list. A step in progress shows its `active_text` when it has one.

| Status | Icon | Token | Words |
| --- | --- | --- | --- |
| `pending` | dot | `muted` | Pending |
| `in_progress` | run | `accent_text` | In progress |
| `completed` | check | `success`, with the text `muted` | Done |
| `abandoned` | x | `muted`, with the text struck through | Abandoned |

**Folding.** A plan of more than eight steps shows only its current steps, which are the steps in progress, or else the first pending step, or else the last step. A button reads Show all and the count, with `aria-expanded`, and once pressed it reads Show fewer steps. The choice holds for the open page across revisions, so a new revision does not fold a plan the user opened. The card head opens and closes the whole tree, as every card does under ADR 0077.

**Browser fixtures.** The daemon test of ADR 0077 also writes `apps/web/e2e/threads/claude-todo-write.json` from the fake agent's `todo-write` fixture, with two revisions of a plan of two steps.

## Consequences

The protocol does not change, and no adapter learns about abandoned steps. A step the agent renames shows as abandoned beside its new text. Codex replaces its plan item in place, so a step it drops within one turn leaves no trace once the client reads the thread again, and the client marks it abandoned only while it watches the turn. A Codex plan of a later turn keeps the steps of earlier turns in the tree, completed or abandoned.

`apps/web/e2e/chat.spec.ts` checks the `added`, `removed`, `accent_text`, `success` and `warning` tokens on a highlighted diff, a file without a grammar, the one plan of the `todo-write` fixture with its step colors, an abandoned step, and folding and unfolding a plan of nine steps. `packages/client/src/plan.test.ts` covers the fold of revisions.

Measured on 2026-12-29, `foreground`, `muted`, `accent_text`, `success`, `warning` and `danger` reach 4.5 to 1 on `layer_1`, `added` and `removed` in ten of the twelve built-in themes. In `clay-light`, `muted`, `accent_text`, `success`, `warning` and `danger` fall to between 4.33 and 4.47 on `removed`. In `tokyo-night`, `accent_text` reaches 4.48 and `danger` 4.26 on `added`. Issue #177 moved the fills and left the text tokens alone, since they also color text on every layer. `clay-light` takes `removed` `#edd3d3`, which is `#ebcece` moved 10 percent toward `layer_1`, and its lowest text token, `success`, reaches 4.51 on it. `tokyo-night` takes `added` `#233a45`, which is the upstream `green2` at 22 percent over `bg` in place of 25 percent, and `danger` reaches 4.50 on it. `packages/ui/themes/README.md` records both departures. `builtin-themes.test.ts` checks the six text tokens on `added` and `removed` for every built-in theme, so a palette edit that drops one of them below 4.5 to 1 fails the `web-test` check. The inspector's Plan section still reads No plan yet. It can take its steps from `planOf` when the issue that fills the inspector lands. The review view of #60 reuses `FileDiff` and its colors, and adds split mode, comments and lazy mounting as ADR 0049 describes.
