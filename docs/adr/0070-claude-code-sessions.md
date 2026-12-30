# 0070. Claude Code sessions

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-28, the answer to `server/discover` and reads in the default mode settled under ADR 0074
- Amended: 2026-12-29, one plan in the chat under ADR 0084
- Amended: 2026-12-29, the scopes of approval rules under ADR 0081
- Amended: 2026-12-29, the model, effort and mode of each process under ADR 0083
- Amended: 2026-12-29, only a result answers a request to the clients, and a client that reads a thread receives its waiting requests, under ADR 0089

## Context

[ADR 0015](0015-claude-code-integration.md) runs the unmodified `claude` binary in print mode with stream-json on both sides for users who log in with their own subscription, and it sends permission prompts to an MCP tool the daemon hosts. Issue #36 maps that stream onto the Thread, Turn and Item model of [ADR 0008](0008-wire-protocol.md). It holds a session across prompts, maps tool calls, thinking, todos and diffs to items, and keeps Claude.ai credentials from the coordinator.

[ADR 0065](0065-agent-process-supervision.md) gives adapters `Supervisor::start` with a `Launch`, requires `--permission-mode` with `manual` or `plan`, and leaves two checks to this issue. The first is whether `manual` asks before each action on the pinned version. The second is whether SIGINT to the process group reaches `claude` through the `buildFHSEnv` wrapper of [ADR 0032](0032-agent-binaries-from-llm-agents-nix.md). [ADR 0068](0068-task-creation-flow.md) names the thread of a task by its task id, and its `turn/start` carries only the prompt, so the daemon cannot tell which agent a task runs. [ADR 0040](0040-fake-agent-transcripts.md) gives the fake agent the Claude stream-json wire, a stdio MCP client for the permission prompt tool, and eight Claude fixtures. Its consequences note that it starts only stdio MCP servers.

The Codex adapter of issue #39 is built at the same time and needs the same session layer, so the layer is shared and the Codex mapping is its own record.

The wave 3 specification step of #48 observed the pinned `claude` 2.1.356 with no account. SIGINT ends the turn with `terminal_reason` `aborted_streaming` and the process exits 0 even with stdin open. Todo tools are off by default on `claude-opus-5-6`, `CLAUDE_CODE_ENABLE_TASKS=0` with `--allowedTools TodoWrite` enables `TodoWrite`, and `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` enables the `TaskCreate` family. `AskUserQuestion` goes through the permission prompt tool, and its answers return as an `allow` whose `updatedInput` holds an `answers` object keyed by question text.

Running the pinned binary for this record, with an empty `HOME` and no account, shows the following.

- The help text lists `--permission-mode` with the choices `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk` and `plan`, and `--permission-prompts` with `host` as the default and `none`, which denies every prompt. It also lists `--session-id`, which takes a UUID, `--resume`, `--include-partial-messages`, `--mcp-config`, `--strict-mcp-config` and `--allowedTools`.
- With `--permission-mode manual` the `init` line reports `permissionMode` as `default`, and with `plan` it reports `plan`.
- In a workspace whose `.claude/settings.json` sets `permissions.defaultMode` to `acceptEdits`, the `init` line reports `acceptEdits` without the flag and `default` with `--permission-mode manual`.
- Without an account the turn ends with a synthetic assistant line and a `result` whose `terminal_reason` is `api_error`, so no tool call and no permission prompt could be observed.

No other tool's source was studied for this record. The observations are of the pinned binary's behavior, and the specification of #48 stays out of the repository under [ADR 0003](0003-clean-room-specifications.md).

## Decision

**Session layer.** `crates/angelia-daemon/src/session.rs` holds `Sessions`, one session per task. The first `turn/start` of a task names its agent in the new optional member `agent` of `TurnStartParams`, and `Sessions` makes the adapter of that agent. Later turns go to the same adapter whatever they name, and an unknown agent is `AGENT_REFUSED`. An adapter implements `Adapter`, whose `turn` starts a turn and returns its id once it has started and whose `interrupt` stops it. It writes the thread only through its `Recorder`. Each recorder call updates the thread the daemon keeps and sends `turn/started`, `turn/completed`, `item/started`, `item/updated` or `item/delta` to every client of the tenant under `routing.thread`. `thread/read` returns that thread, and a task without a session reads an empty one. Turn ids are `tu-<n>` and item ids are `it-<n>`, unique within the thread.

**Requests to clients.** The recorder sends `approval/request` and `ask/request` with ids `da-<n>`, which it also writes into `routing.request`, and leaves out `routing.client`, so every client of the tenant receives the request under [ADR 0051](0051-routing-between-clients-and-daemons.md). The daemon hands each response it receives to the request with that id. The first answer wins, and later ones are ignored. A request whose future ends without an answer is withdrawn, and each new connection to the coordinator sends every pending request again, so a client that connects later can answer it. The notification buffer grows from 64 to 1024 messages, since a turn streams one `item/delta` for each chunk of text.

**Amendment under ADR 0089.** [ADR 0089](0089-delivery-of-approvals-and-questions.md) has the first answer with a result win. An error answer from a client is logged and leaves the request waiting, so it no longer denies a call. A result that names an option or scope the request did not offer still denies it. A client that reads a thread with `thread/read` also receives each waiting request of that thread again, under the same id, so a client that joins later answers it without waiting for the daemon to reconnect.

**Environment.** The daemon keeps the environment of each `environment/resolve` for its task. `turn/start` runs in that environment, or resolves it once when none is kept. ADR 0065 already refuses `environment/resolve` while the agent of the task runs.

**Process.** The Claude adapter starts `claude` with `-p`, `--input-format stream-json`, `--output-format stream-json`, `--verbose`, `--include-partial-messages`, `--permission-mode manual`, `--permission-prompt-tool mcp__angelia__approve`, `--mcp-config` naming the relay below, `--strict-mcp-config` and `--allowedTools=TodoWrite`. It also sets `CLAUDE_CODE_ENABLE_TASKS=0`. The first process of a task passes `--session-id` with a new UUID, and every later process passes `--resume` with the session id the last line reported. Under [ADR 0083](0083-claude-code-turn-controls.md) a process also takes the model, effort and mode the task chose, and Plan only replaces `manual` with `plan`. One process serves every turn while it runs in the task's choice, and a turn that changes the choice starts a new process that resumes the session. Each prompt is one user line on standard input, and a second `turn/start` while a turn runs is `AGENT_REFUSED`. An interrupt sends SIGINT through the supervisor and records the turn as interrupted. The process then exits 0, so the next turn starts a new process that resumes the session. `--strict-mcp-config` keeps an MCP configuration the agent writes into the workspace from starting servers. `TodoWrite` changes only the agent's plan, so it runs without a prompt.

**Permission mode.** `--permission-mode manual` is the default approval mode, which ADR 0019 requires. The pinned binary reports it as `default`, and the flag wins over a mode that a settings file in the workspace chooses, which is the reason ADR 0065 requires the flag. In the default mode the binary asks before each action its settings do not allow, through the prompt tool, since `--permission-prompts` defaults to `host`. Whether it also asks before reads was not observed without an account. Plan only arrives with the `mode` member of `TurnStartParams` under ADR 0083, which runs it with `--permission-mode plan` and without the file change tools.

**Permission prompt tool.** `--mcp-config` names one stdio server, `angelia`, whose command is the daemon's own binary as `angelia-daemon mcp-relay <socket>`. The relay copies its standard input and output to a Unix socket the adapter binds in `mcp` under the state directory, with mode 0700 on the directory, and the daemon serves MCP over the socket. It serves the first connection only. It answers `initialize` with the client's protocol version and a `tools` capability, `tools/list` with the one tool `approve`, `ping` with an empty result, and any other request with -32601. A `notifications/cancelled` withdraws the call it names, and a closed connection withdraws every open call. Each call returns one text block holding the decision as JSON.

1. `AskUserQuestion` becomes an `ask/request`. Each question gets the id `q<n>`, each option the id `c<n>`, `multiSelect` becomes `multiple`, and `free_text` is set. The decision is an `allow` whose `updatedInput` is the input with an `answers` object, keyed by question text, holding the labels of the chosen options and any free text joined with `, `.
2. Every other call becomes an `approval/request` for the item of the tool use, titled as its tool card, with the options `allow`, `deny` and `deny_and_stop` and the scopes of [ADR 0081](0081-approval-rules-on-the-coordinator.md). A matching approval rule answers the call before any request is sent. `allow` returns the input unchanged as `updatedInput`, `deny` returns a `deny` with a message, and `deny_and_stop` also sets `interrupt`. An answer that names an option or scope the request did not offer, or an error answer, denies the call.

While a prompt is open, its approval or ask form item is `pending` and the tool use's item is `pending`. A withdrawn prompt leaves its item `failed`.

**Items.** The adapter reads only the members named here.

| Line | Item |
| --- | --- |
| The prompt the daemon sends | `user_message`, `completed` |
| `stream_event` with a `text` or `thinking` block | `agent_message` or `thinking`, `in_progress`, grown by `item/delta`, completed by the `assistant` line of the same block |
| `assistant` with a `text` or `thinking` block that did not stream | `agent_message` or `thinking`, `completed` |
| `assistant` with `tool_use` of `Write`, `Edit`, `MultiEdit` or `NotebookEdit` | `diff`, proposed from the input and the file as it is, then rebuilt from the result's `structuredPatch` or created content |
| `assistant` with `tool_use` of `TodoWrite` | `todo_list` with the whole list |
| A result of `TaskCreate` or `TaskUpdate` | `todo_list` with every task the session created so far |
| `assistant` with any other `tool_use` | `tool_call` with a kind and a title from the tool, its output from the result, and for `Bash` exit code 0 or the status in `Exit code <n>` |
| `assistant` with `is_api_error_message` | none, and its text becomes the error of the turn |
| `result` | ends the turn as `completed`, `interrupted` when the daemon interrupted it or `terminal_reason` starts with `aborted`, or `failed` with the error |

A `result` carries the usage of its own turn, and its `total_cost_usd` counts from the start of the process, so a turn's cost is the difference from the last result of the same process. A process that exits during a turn fails the turn with its status and the last line of standard error. A tool use without a result when the turn ends leaves its item `failed`.

**Task state.** The supervisor reports `running` when a process starts. The adapter reports `running` at each later turn on a process that still runs, `waiting` while a prompt is open and `running` once the last one is answered, and `review` when a turn ends, before `turn/completed`. The Codex adapter reports the same sequence.

**Credentials.** No credential is passed to the process, and the login stays inside the binary on the daemon host. Only the members the table names leave the daemon. The `init` line's `apiKeySource`, any account or token member, and every line type the table does not name stay in the daemon, and a test replays such lines and checks that no message the daemon sends holds them.

**Client.** The new task flow of ADR 0068 sends `turn/start` with the task's agent. The daemon now reports `running` before it answers, so the coordinator refuses the client's own move to `running` with -32004. The client accepts that refusal when the task is already `running`, `waiting` or `review`, and keeps that state.

**VM test.** On Linux `testTools` holds the fake agent as `claude` inside the same `buildFHSEnv` wrapper as the real binary. The NixOS VM test runs one session through the coordinator. The permission prompt reaches the client through the relay from inside bubblewrap and is approved, then the turn is interrupted while it streams. The fake agent exits 0, which shows that SIGINT to the group reaches the process inside bubblewrap. No process of the session remains afterwards.

**Signals through the wrapper.** The `bwrap` parent that the wrapper starts is in the agent's process group, so it receives the SIGINT of an interrupt and the SIGTERM of a stop. The first VM test run showed that it dies of the SIGINT, and the supervisor then read signal 2 as the exit. Its `--die-with-parent` then sends SIGKILL to the agent, which can come before the agent has ended the turn and saved its session. The wrapper ignores SIGINT and SIGTERM in the shell that starts `bwrap`, and resets both to their defaults with `env --default-signal` just before the launcher runs inside. The agent handles both signals itself and `bwrap` exits with its status. SIGKILL still ends every process of the group. The daemon's unit tests replay the same transcript.

## Consequences

The adapter has no vendor account behind it in any test. The fixtures of ADR 0040 and the tests' own transcripts encode what the specification of #48 describes, and three behaviors were not observed on the real binary. These are whether `--resume` in print mode keeps the session id, whether the binary accepts the error answer to `server/discover` that the fake agent tolerates, and whether the default mode asks before reads. [ADR 0074](0074-permission-prompts-within-the-tool-timeout.md) records that the pinned binary accepts the error answer and that the documentation has the default mode read within the workspace without asking. A vendor bump re-checks the session id and the reads with an account.

The threads live in the daemon's memory, so a daemon that restarts reads empty threads, while the agent's session survives on disk and the next turn resumes it with a new process. A client that joins mid-turn reads the thread with `thread/read` and receives pending requests on the next connection of the daemon, not at once. Under [ADR 0089](0089-delivery-of-approvals-and-questions.md) the read itself delivers them.

Approvals offer the scopes of the approval rules of ADR 0081, and `harness/list` with its `mode` member brings Plan only. A `TodoWrite` call is one `todo_list` item, so a turn that revises its plan records one item per revision. The chat folds them into one plan under [ADR 0084](0084-inline-diffs-and-the-todo-tree.md). A proposed diff is only as exact as the file it was computed from, and the diff from the result replaces it.

A socket path has a limit of about 100 bytes, so a state directory of more than about 80 bytes cannot host a session. The modules' state directories are short. Another process of the daemon's user could connect to a socket before `claude` does, in the moment between the bind and the agent's own connection. It could then ask for approvals under the task, and the agent would get no answers. The directory's mode keeps other users out.

The protocol gains `TurnStartParams.agent`, and `just codegen` carries it into `packages/protocol`. `angelia-daemon` gains the hidden `mcp-relay` subcommand and an integration test for it, which also makes cargo build the binary that the unit tests run as the relay. `nix/rust.nix` adds `nix/tests/claude-session.toml` to the Rust sources.
