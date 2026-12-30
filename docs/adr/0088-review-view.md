# 0088. Review view

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-30, Land and `review.land` start a landing under ADR 0090

## Context

Issue #60 adds the review view of the web client. It asks for split and unified modes, inline comments batched with a counter, a send action, drafts that persist, a badge that counts pending comments and files that can be marked viewed.

The records it builds on settle most of the data. [ADR 0063](0063-workspace-diffs.md) serves the diff of a task's workspace in pages against one tree, and [ADR 0075](0075-review-comments.md) keeps the drafts of each task on the daemon under a revision and sends them as one turn with `review/submit`. [ADR 0049](0049-diff-viewer-library.md) chose `react-diff-view`, which anchors rows below a change by its key and reports gutter clicks with the change and its side. It draws every row it is given, so ADR 0049 asks the view to mount a file's diff only when it nears the viewport and to keep a large file collapsed until opened. [ADR 0084](0084-inline-diffs-and-the-todo-tree.md) gave the chat `FileDiff` with its colors, and leaves split mode, comments and lazy mounting to this issue.

Three things remain open. No record says where the marks of viewed files live or when they lapse, or where the choice of split or unified view is kept. [ADR 0060](0060-client-settings.md) notes that the letter shortcuts the mockups draw for review act only while their view has focus, which the command registry cannot express, and leaves the change to the first issue that adds one. The Review mockup in `docs/design/` draws the toolbar, a file list with a check box for each file, the draft comment cards and the comment form.

No other tool's source was studied for this record, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Route.** The review of a task is `/tasks/$taskId/review`, and the Review tab of the center header opens it. The view reads every page of the diff and the drafts with `review/read` when it opens, and Reload reads both again with no `tree`, so the reviewer sees the agent's later work. Each later page names the tree of the first.

**Layout.** A toolbar on `layer_1` shows the counts of files and lines and how many files are viewed, the Unified and Split switch, Reload, an optional message to the agent and Send with the number of drafts. Below it, the changed files are listed by folder on the left, and each file follows on the right with its path and counts in a head that opens and closes it. Every file goes through `FileDiff`, which now takes the view type, the rows to draw below changes, the selected changes and the gutter events. The parse of a change moves to `apps/web/src/parse-diff.ts`, so the review view and `FileDiff` share it.

**Comments.** A click on a line's gutter opens the comment form below that line, and a click with Shift on the same side stretches its range. A removed line takes the `old` side and every other line the `new` side, and a renamed file names its old path on the old side, as ADR 0075 requires. The form also holds the side and the first and last line as fields, so a comment can be placed from the keyboard. Each draft shows below the last line it names, with its lines in the words of the prompt of ADR 0075 and buttons to edit and delete it. A draft whose line the diff no longer shows is listed below its file.

**Saving.** Each new, edited or deleted draft is one edit, which the page applies to the drafts it holds and sends whole with `review/save`. A save refused with `REVIEW_STALE` applies the same edit to the drafts the refusal carries and tries again, up to three times, so a draft another client saved meanwhile is kept. Drafts are known by their path, side, lines and text, since a `ReviewComment` has no id. An edit of a draft that another client deleted brings it back, and a delete of a draft already gone changes nothing. A submit refused as stale shows the drafts the refusal carries and asks the reviewer to check them and send again, so the reviewer never sends drafts they have not read. The submit names the task's agent.

**Badges.** Send carries the number of drafts, which take the `warning` fill with `background` text, as the mockup draws them. Each row of the file list carries the number of drafts on that file. The Review tab carries the number once the page has read the drafts of that task, and the shell sends no `review/read` of its own.

**Viewed files.** The marks are kept per device in `localStorage` under `angelia.viewed.<task>`, a map from each path to a digest of the diff it was marked on. The digest is FNV-1a over 32 bits of the change kind, the paths and the hunks, so a file whose diff changes loses its mark. Marking a file folds it and clearing the mark opens it. A viewed mark is a reading aid that changes no record and no landing, so it stays on the device as the inspector state does under ADR 0060.

**Split or unified.** The choice is kept per device in `localStorage` under `angelia.review_layout`, holding `unified` or `split` as JSON, and it starts as `unified`. A phone and a wide monitor want different answers, as ADR 0060 reasons for the inspector.

**Lazy mounting.** A file's diff mounts once it comes within 1,200 px of the visible part of the view, observed against the view's scroll container, and stays mounted. Until then a placeholder holds the height of its lines. A file with more than 1,500 diff lines stays folded until opened. A file the daemon marked `omitted` says that it is too large for one page, and a binary file says that it is binary.

**Commands.** The registry gains the group Review. Its commands are registered while the review view is mounted and are removed with it, which is the focus ADR 0060 asks of letter shortcuts, so the registry needs no change. Under ADR 0048 an unmodified shortcut does not act while the user types in a field.

| Command | Shortcut | Action |
| --- | --- | --- |
| `review.next-file` | `J` | Moves to the next file |
| `review.previous-file` | `K` | Moves to the previous file |
| `review.viewed` | `V` | Marks the current file viewed or not viewed |
| `review.comment` | `C` | Opens a comment on the first changed line of the current file |
| `review.layout` | `S` | Switches between unified and split view |
| `review.reload` | `R` | Reads the diff and the drafts again |
| `review.send` | `Alt+Shift+S` | Sends the drafts |
| `review.land` | `L` | Opens the Land form of [ADR 0090](0090-landing-target-and-the-land-form.md) |

## Consequences

This record amends ADR 0059, whose first build left Review a disabled tab, and ADR 0060, which left the focus of letter shortcuts open. The protocol does not change. `packages/client` gains `readReviewDiff`, `saveReviewEdit` and the helpers they use, which `review.test.ts` covers. `apps/web/e2e/review.spec.ts` checks drafts that survive a reload, the badges, a stale save that keeps another client's draft, the submit with its message, marks that last across a reload and lapse with a new diff, the keyboard commands, split view, lazy mounting and a large file that stays folded.

A second client sees a draft only at its next read or its next stale save, since ADR 0075 sends no notification of a change. The tab's badge stays empty until the review view of that task has opened on this page. Viewed marks do not follow the user to another device, and the keys of every reviewed task stay in `localStorage` until it is cleared.

The view departs from the Review mockup in four places. Its Land button opens the form of ADR 0090 where the mockup draws Sign and land, since the web client cannot sign under ADR 0072 and the desktop app signs on its signing screen. The inspector shows no count of unsent comments in Before landing, because the inspector is shared with the chat and its sections arrive with the issue that fills it. The whitespace options of ADR 0063 are not offered yet. The file list names each folder once above its files, where the mockup repeats it below each file.
