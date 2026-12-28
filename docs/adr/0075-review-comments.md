# 0075. Review comments

- Status: Accepted
- Date: 2026-12-28

## Context

Step 7 of the task lifecycle has the user review the diff, batch inline comments back to the agent, and repeat until the change is ready. Issue #42 asks that a batch of comments with an optional message reach the agent as a new turn. Each comment carries a file, a line range and text, the batch becomes one prompt for Claude Code and for Codex, and draft comments persist across client restarts. Issue #60 builds the review view on top of this with a counter of pending comments.

[ADR 0063](0063-workspace-diffs.md) serves the diff of a workspace against its task base in pages, and its consequences anchor the comments of this issue to the paths and lines of its hunks. A hunk numbers its removed lines in the file at the base and its added and context lines in the file as the workspace has it. [ADR 0070](0070-claude-code-sessions.md) gives every adapter one entry point, `Sessions::turn`, which takes the text of a prompt and the agent the first turn names. The Claude Code adapter writes that text as one user line, and the Codex adapter of [ADR 0071](0071-codex-adapter.md) sends it as one text input. Both record it as the turn's `user_message`. The threads live in the daemon's memory, while the daemon keeps workspaces, approvals and registrations as JSON files in its state directory.

No other tool's source was studied for this record, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Comments.** A `ReviewComment` has a `path` relative to the workspace root, a `side`, the lines `start` and `end` counted from 1 with `end` equal to `start` for one line, and `text` as Markdown. `side` is `new` by default, for lines of the file as the workspace has it, or `old` for removed lines, which are lines of the file at the task base. For a renamed file the path is the new path on the new side and the old path on the old side. The daemon refuses an empty path, an absolute path, a path with a control character, a range that starts at 0 or ends before it starts, and text that is only whitespace, all as invalid params.

**Drafts.** The daemon keeps the drafts of every task in `reviews.json` in its state directory, mode 0600, written whole on every change. A client that restarts reads them back, and so does a daemon that restarts. The daemon is the source of truth for workspace state, so the drafts are kept with it and every client of the tenant sees the same ones. The drafts of a task carry a `revision`, which is 0 before the first save and grows by one with every change. An archived task's drafts are removed.

**Methods.** Three requests travel from client to daemon, each naming its task in the params.

1. `review/read` returns the `Review` of a task, which is its `task`, its `revision` and its `comments` in the order they were saved.
2. `review/save` replaces every draft of the task and returns the new `Review`. Its `revision` must equal the stored one.
3. `review/submit` sends the drafts as one prompt in a new turn. Its `revision` must equal the stored one, so the reviewer sends what they read. It takes an optional `message` and an optional `agent`, which a task whose session the daemon no longer holds needs, as the first `turn/start` does. The result names the `turn` and the `review` that is left.

A `revision` that differs from the stored one is refused with the new `error_code::REVIEW_STALE`, -32009, whose `data` is the current `Review`, so a client can merge its edits and try again. Saving the whole set keeps the protocol to one write method, and the revision keeps two clients from replacing each other's comments unseen.

**Prompt.** The daemon renders the prompt itself, so both adapters receive the same text through `Sessions::turn`. The message opens it when it holds more than whitespace. A sentence follows that gives the number of comments and says that each names a path relative to the workspace root and lines of the file as the reviewer read it, and that removed lines are lines of the file at the commit the task started from. Each comment then has a level-two heading with its path as a code span and its lines, such as `lines 10 to 12` or `removed line 4`, and its text quoted line by line, so headings and lists in the text stay inside the comment. The comments are sorted by path, then removed lines before the others, then by line, and comments that compare equal keep their order.

**Submit.** A submit with no comments is invalid params, since a message alone is a `turn/start`. The turn starts in the workspace and the environment that `turn/start` uses, and the daemon removes the sent comments from the drafts only once the turn has started. A turn the agent refuses, such as a second one while a turn runs, leaves the drafts as they were. A comment saved while the batch was on its way stays in the drafts, and the revision grows. One submit runs at a time for each task, and a second one that arrives meanwhile is refused with `AGENT_REFUSED`. If the file cannot be written after the turn has started, the daemon logs the failure and answers with the drafts it holds in memory, since the agent already has the prompt.

## Consequences

Issue #60 reads the drafts with `review/read` when the review view opens, saves each change with `review/save`, counts the `comments` for its badge, and sends them with `review/submit`. A client merges after `REVIEW_STALE` from the `data` alone. No notification tells other clients that the drafts changed, so a second client sees a change at its next read or its next stale save. A `review/changed` notification can follow as a new method when #60 needs it.

Line numbers refer to the files as the reviewer read them. The agent may have changed a file since, and the prompt does not quote the commented lines or name the reviewed tree. A later optional member can carry the `tree` of the reviewed page, so the daemon can quote the lines from it.

The prompt is the text of an ordinary turn, so the thread shows it as the turn's `user_message`, and the agent of either vendor reads it as Markdown. A daemon that crashes between the start of the turn and the write of the file keeps the sent comments as drafts, and the reviewer sees them again. The file holds every task's drafts, so its size grows with the number of open reviews.

The protocol gains `review/read`, `review/save`, `review/submit`, `ReviewSide`, `ReviewComment`, `Review`, `ReviewReadParams`, `ReviewSaveParams`, `ReviewSubmitParams`, `ReviewSubmitResult` and `error_code::REVIEW_STALE`. `just codegen` carries them into `packages/protocol`, and `packages/client` gains `errorCode.reviewStale`.
