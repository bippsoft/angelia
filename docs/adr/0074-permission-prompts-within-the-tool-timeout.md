# 0074. Permission prompts within the tool timeout

- Status: Accepted
- Date: 2026-12-28

## Context

[ADR 0015](0015-claude-code-integration.md) sends the permission prompts of `claude` to an MCP tool the daemon hosts, and [ADR 0019](0019-agent-permissions-and-approval-rules.md) turns each prompt into a request to the client. [ADR 0070](0070-claude-code-sessions.md) built the tool for issue #36. It serves `approve` over the relay, turns `AskUserQuestion` into an `ask/request` and every other call into an `approval/request`, and withdraws a call that `claude` cancels. Issue #37 also asks that each answer return to `claude` within its timeout. A call waits on a human, who can be away for hours, and nothing in ADR 0070 bounds the wait or keeps the binary from giving up first.

The environment variables page of the Claude Code documentation at `code.claude.com/docs/en/env-vars` describes three limits on an MCP tool call.

- `MCP_TOOL_TIMEOUT` is the timeout of a tool call, 100,000,000 ms or about 28 hours by default. A per-server `timeout` in the MCP configuration overrides it for that server.
- `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT` aborts a call whose server sends no response and no progress notification for 30 minutes, the default for a stdio server. A per-server `timeout` of at least 1000 raises the idle window of that server to at least its own value.
- `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` moves a tool call that still runs after 2 minutes to a background task, and `0` turns that off.

Running the pinned `claude` 2.1.356 for this record, with an empty `HOME`, no account and a stdio server of our own in `--mcp-config` whose entry holds `timeout`, shows the following.

- The binary sends `server/discover` first. The server answered it with error -32601, and the binary went on with `initialize`, `notifications/initialized` and `tools/list`.
- The `init` line reports the server as `connected`, so the binary accepts the `timeout` member. It lists no tool of the server among its tools, so the prompt tool is hidden from the model.
- Without an account no tool call happens, so whether the binary applies the three limits to calls of the prompt tool was not observed.

The permissions page at `code.claude.com/docs/en/permissions` says that the default mode, which `--permission-mode manual` selects, asks before Bash commands, file changes, web fetches and web searches. It does not ask before file reads and Grep within the working directories.

No other tool's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**The daemon owns the limit.** The `angelia` entry of `--mcp-config` sets `timeout` to the prompt timeout plus one minute, which is 86,460,000 ms. The entry overrides any `MCP_TOOL_TIMEOUT` the task environment or a settings file sets, and by the documentation it also raises the idle window. The adapter sets `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` to `0` beside `CLAUDE_CODE_ENABLE_TASKS`, so a prompt that waits is never moved to a background task.

**Every call is answered in time.** A call waits 24 hours for a client. When no answer arrives in that time, the daemon withdraws the request and returns a `deny` with `interrupt` and the message that no answer arrived in time. The prompt's approval or ask form item and the tool use's item fail as for any withdrawn prompt, and the interrupt ends the turn, so the task moves to `review` and stops waiting on a user who is gone. A later answer to the withdrawn request is ignored. `AskUserQuestion` follows the same rule, since an agent that goes on with a guessed answer is worse than a turn that stops. The tests shorten the wait through `claude::Options`.

**Progress while a call waits.** A `tools/call` whose `_meta` names a `progressToken` gets a `notifications/progress` with that token each minute while it waits, with `progress` counting from 1. The documentation names progress as what resets the idle timeout, so a prompt survives a binary that ignores the entry's `timeout` for the idle window.

**Two questions of ADR 0070.** The observation above answers whether the binary accepts the error answer to `server/discover`, and it does. The permissions page answers whether the default mode asks before reads within the workspace, and it does not. That answer comes from the documentation and was not observed. Whether `--resume` in print mode keeps the session id stays open.

## Consequences

Issue #37 is the timeout, the progress notifications and the tests on top of the tool of ADR 0070. The daemon's unit tests run both fixtures with a wait of 300 ms and check that the turn ends as interrupted with the prompt's item failed. They also check the `--mcp-config` entry and the progress notifications. The `ask-user-question` fixture gains a `deny_interrupt` branch, which the fake agent's tests drive.

A user who answers after 24 hours finds the turn ended and starts a new one, which resumes the session. The limit is a constant in the daemon, and a setting can replace it if a deployment needs a different one.

Whether `claude` applies the entry's `timeout`, the idle window and the background rule to calls of its prompt tool is not observed. A vendor bump re-checks it with an account. Under the MCP specification a client that gives up on a request sends `notifications/cancelled`, which withdraws the call as ADR 0070 describes. The agent can also write a settings file in the workspace whose `env` block sets the variables, and a shorter limit there only makes its own prompts fail sooner.
