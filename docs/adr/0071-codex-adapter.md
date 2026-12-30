# 0071. Codex adapter

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-29, the scopes of approval rules under ADR 0081
- Amended: 2026-12-29, the sandbox policy of a turn's mode under ADR 0080
- Amended: 2026-12-29, an error from a client leaves the request waiting under ADR 0089

## Context

[ADR 0016](0016-codex-integration.md) drives Codex through `codex app-server` over stdio and maps its threads, turns, items and approval requests onto the model of [ADR 0008](0008-wire-protocol.md) and the approval flow of [ADR 0019](0019-agent-permissions-and-approval-rules.md). [ADR 0044](0044-codex-app-server-code-generation.md) generates the types in `angelia-codex-protocol` from the stable schema of the pinned `codex` 0.179.0 and leaves to issue #39 the result type of each method. [ADR 0065](0065-agent-process-supervision.md) starts the process through the `Supervisor`, refuses command line flags that skip the user, and asks the Codex adapter to apply the same rule to the policies the App Server takes in its own requests. [ADR 0070](0070-claude-code-sessions.md) adds the session layer in `crates/angelia-daemon/src/session.rs`, with a `Recorder` per task, the `Adapter` trait, the routing of `turn/start`, `turn/interrupt` and `thread/read`, and the answers to the daemon's requests. Its `Sessions::turn` picks the adapter by the `agent` the first turn names.

Issue #39 asks that approvals from Codex reach the client as approval requests, that a turn can be interrupted, and that diffs from Codex become diff items. The fake agent of [ADR 0040](0040-fake-agent-transcripts.md) replays seven Codex fixtures, which cover a streamed message with reasoning, a command behind an approval, a file change behind an approval, a request for user input, plan updates, a failed turn and an interrupted turn.

A comment on issue #39 records two findings against the pinned binary. Some signed-in sessions default to automatic review of approvals unless `approvalsReviewer` is `user`, and the App Server opened a WebSocket to the vendor after `thread/start` without being asked.

The adapter was written from the committed schema, the fixtures and this repository. No other project's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Process.** The first turn of a task starts `codex app-server` with no other argument. The adapter sends `initialize` with `clientInfo` naming `angelia-daemon` and the daemon's version and with no capabilities, so `experimentalApi` stays unset under ADR 0044, and then `initialized`. It starts a Codex thread with `thread/start` in the workspace, with the approval policy `on-request`, `approvalsReviewer` set to `user` and the sandbox `workspace-write`. The process serves every later turn of the task. When it has exited, the next turn starts a new one, which resumes the same Codex thread with `thread/resume`, the same three policies and `excludeTurns`, since the Angelia thread already holds the earlier turns.

**Policies.** Before `thread/start`, `thread/resume` and `turn/start` the adapter refuses the approval policy `never`, any granular approval policy, a reviewer other than `user`, the sandbox mode `danger-full-access`, and the sandbox policies `dangerFullAccess` and `externalSandbox`. The refusal is `error_code::AGENT_REFUSED`, as for a refused command line under ADR 0065. `turn/start` sets no policy of its own, so the thread's policies hold.

**Amendment under ADR 0080.** [ADR 0080](0080-harness-list-and-codex-turn-controls.md) supersedes the last sentence. A Plan only turn sends the `readOnly` sandbox policy, and the first build turn after it sends `workspaceWrite`, since a turn's policy holds for later turns. Any other turn still sets no policy, and the approval policy and the reviewer stay those of the thread.

**Turns.** Each `turn/start` from a client is one Codex `turn/start` with the prompt as one text input, and the adapter answers the client once Codex has started the turn. The Angelia turn is recorded the first time either the result or `turn/started` names the Codex turn. `turn/completed` ends it as `completed`, `interrupted` or `failed`. A failed turn carries the message of the turn's own error, or else of the last `error` notification that Codex will not retry. Usage comes from the last breakdown of `thread/tokenUsage/updated`, with `totalTokens` as the context tokens and `modelContextWindow` as the window. The model is the one the result of `thread/start` or `thread/resume` names.

**Items.** Each Codex item becomes one Angelia item with an id from the recorder.

| Codex item | Angelia item | Status |
| --- | --- | --- |
| `userMessage` | `user_message`, the text inputs joined by newlines | `completed` |
| `agentMessage` | `agent_message`, grown by `item/agentMessage/delta` | `in_progress` until `item/completed` |
| `reasoning` | `thinking`, the summary parts or else the content, grown by the reasoning deltas | `in_progress` until `item/completed` |
| `commandExecution` | `tool_call` named `commandExecution`, titled by the command, with its output and exit code | from the item, with `declined` as `failed` |
| `fileChange` | `diff`, one change per file with its path relative to the workspace | from the item, with `declined` as `failed` |
| `mcpToolCall` | `tool_call` named `server.tool`, with the error or the text of the result | from the item |
| `dynamicToolCall` | `tool_call` named by the tool | from the item |
| `webSearch` | `tool_call` named `webSearch` of kind `fetch`, titled by the query | `in_progress` until `item/completed` |

A command whose parsed actions all read is of kind `read`, one whose actions all read, list or search is `search`, and any other is `execute`. `item/fileChange/patchUpdated` replaces the changes of its diff item. `turn/plan/updated` becomes one `todo_list` item per turn, which each update replaces. Other item kinds, `turn/diff/updated` and notifications outside this list are not shown, since the diff items already carry each change.

**Approvals.** `item/commandExecution/requestApproval` and `item/fileChange/requestApproval` each become an `approval` item and an `approval/request`. The prompt's call is the item of the command or the diff, which is `pending` while the approval is open and returns to `in_progress` once accepted. Its options are the Codex decisions, by their own names.

| Option | Kind | Offered for |
| --- | --- | --- |
| `accept` | `allow_once` | commands and file changes |
| `acceptForSession` | `allow_always` | commands and file changes |
| `acceptWithExecpolicyAmendment` | `allow_always` | commands with a proposed amendment, whose prefix the label names |
| `decline` | `reject_once` | commands and file changes |
| `cancel` | `reject_once` | commands and file changes, which also ends the turn |

The scopes are those of [ADR 0081](0081-approval-rules-on-the-coordinator.md), with a command offered as its call and a file change as its files, and a matching approval rule answers before any request is sent. An answer that names an option or a scope the request did not offer, or an error from the client, fails the approval item, and Codex hears `decline`.

**Amendment under ADR 0089.** An error from a client is logged and leaves the approval or the question waiting for another client under [ADR 0089](0089-delivery-of-approvals-and-questions.md), so it no longer fails the item.

**Questions.** `item/tool/requestUserInput` becomes an `ask_form` item and an `ask/request`. Each option becomes a choice whose id is its label, which is how Codex reads an answer. A question allows free text when Codex marks it `isOther` or offers no options. Each answer goes back as the chosen labels followed by the user's text.

**Waiting.** The task reports `waiting` through the supervisor when the first approval or question opens, and `running` when the last one closes. When `serverRequest/resolved` arrives for a request that is still open, as it does after `turn/interrupt`, the adapter drops the client request and fails its item. Other server requests are answered with error -32601, so Codex goes on without them. These are MCP elicitations, permission requests, dynamic tool calls, token refreshes, attestations and the legacy approvals.

**Interrupts.** `turn/interrupt` from a client becomes a Codex `turn/interrupt` of the matching turn, and its result comes once Codex has answered. A turn that is not in progress, or a task whose process is not running, is invalid params.

**Task state.** The App Server stays up between turns, so no exit moves the task to `review` at the end of a turn, unlike a `claude` that exits after each turn. The adapter reports `review` before each `turn/completed` and `running` when a later turn starts on a process that is still up. A new process gets its `running` from the supervisor. A process that started but could not join the thread is stopped for a restart and reported as `review`. This is the sequence ADR 0070 gives the Claude Code adapter.

**Exit.** When standard output closes, every call that waits for Codex fails, every open approval and question fails, and each turn still in progress fails with the exit status, such as `codex exited with status 1`. The supervisor reports `review` for the exit under ADR 0065.

## Consequences

The adapter lives in `crates/angelia-daemon/src/agent/codex.rs`, with the mapping in `agent/codex/map.rs` and its tests in `agent/codex/tests.rs`. The tests send each turn through `Sessions::turn` with the agent `codex` and answer each request through `Sessions::respond`, as a client does. They drive every Codex fixture of the fake agent through a link named `codex` in the agent directory, and add transcripts for the policies, a second turn, an exit with a resume and a refused thread. The fixtures did not change.

Plan only under [ADR 0060](0060-client-settings.md) is not applied yet, since `TurnStartParams` carries no mode. Once it does, the adapter sends the `readOnly` sandbox policy with the turn and denies file change approvals without asking, and the policy check already allows that policy.

The Codex thread id lives in the adapter's memory. A daemon that restarts starts a new Codex thread for the task's next turn, and the agent loses the earlier conversation while the Angelia thread does not show it. Approval rules wait for their storage in the coordinator, and until then every approval reaches the user. Nothing here stops the WebSocket to the vendor that the comment on issue #39 observed.
