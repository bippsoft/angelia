# 0040. Fake agent and its transcript format

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0028](0028-testing-strategy.md) asks for an `angelia-fake-agent` binary that speaks Claude Code stream-json and the Codex App Server protocol and replays scripted transcripts, with a fixture for every Item kind of [ADR 0008](0008-wire-protocol.md). It does not say how the binary is selected in place of a vendor binary, what a transcript looks like, or how a transcript scripts a run whose course depends on the daemon's answers to approvals and questions.

A transcript has to write vendor lines exactly as the specifications under [ADR 0003](0003-clean-room-specifications.md) describe them, and those lines use JSON `null` in many places. It has to check what the daemon sends, branch on the answer to a permission prompt, and wait for an interrupt. Some values only exist at run time, such as the id of a request the daemon sent or the uuid of its prompt, so a transcript also needs a way to carry a value from an input into a later output.

## Decision

The crate `crates/angelia-fake-agent` builds one binary under Apache-2.0. The protocol comes from `--fake-protocol`, then the `ANGELIA_FAKE_AGENT_PROTOCOL` environment variable, then the name the binary was invoked as, so a link named `claude` or `codex` selects it. The transcript comes from `--fake-transcript` or `ANGELIA_FAKE_AGENT_TRANSCRIPT`. Both options must come before the vendor arguments, and the daemon passes those unchanged, which lets the daemon launch the fake agent through the same code path as the real binary.

A transcript is a TOML file. It names `format`, which is 1 for this version, and `protocol`, which is `claude` or `codex`. `description` and `covers` are for readers and tests, and `covers` lists the Item kinds the fixture exercises. `[vars]` sets the starting variables, and `[[steps]]` lists the steps in order. Every vendor message and every input pattern is JSON text inside a TOML string, usually a multi-line literal string. TOML has no `null`, and keeping the payloads as JSON makes each one read the same as the line on the wire. An `emit` string may hold several JSON values, and each becomes one line.

Each step does exactly one thing.

1. `emit` writes vendor lines.
2. `expect` reads the next message from the daemon and checks that it holds every member of the pattern. `text` checks the prompt text of a Claude user message or a Codex `turn/start`, and `capture` copies values out of the message by JSON pointer into variables.
3. `request` asks the daemon something and branches on the answer. For Claude it calls the permission prompt tool over MCP, and for Codex it sends a server request. The branches sit under `on`, keyed by the outcome, which for Claude is `allow`, `deny`, `deny_interrupt` or `invalid` and for Codex is the vendor decision, `answer`, or `error`. Both protocols add `interrupt`, for SIGINT or a `turn/interrupt` while the request is pending, and `timeout`, which `timeout_ms` enables. An answer with no branch is a mismatch.
4. `signal` waits for SIGINT, which is how the daemon interrupts `claude`.
5. `pause_ms` sleeps, `stderr` writes a line to stderr, `end` stops the script and sets the exit status for when stdin closes, and `exit` exits at once.

A string that is exactly `${name}` becomes the variable's value with its JSON type, so a captured integer id stays an integer. A placeholder inside a longer string, or in an object key, becomes the value's text. `$${` writes a literal `${`, and a name starting with `env.` reads the environment. The fake agent sets `cwd` for both protocols, `session_id`, `model` and `input_uuid` for Claude, and `codex_home`, `platform_os` and `request_id` for Codex.

The fake agent handles the protocol mechanics that do not belong in a script. For Claude it fills in `session_id` and `uuid` on lines that lack them, drops `stream_event` lines without `--include-partial-messages` and replays without `--replay-user-messages`, refuses to start without `--verbose`, exits 1 on a line that is not JSON or a message whose role is not `user`, skips input of other types, and exits 143 on SIGTERM. It starts the stdio MCP server that owns the tool named by `--permission-prompt-tool` and runs the MCP handshake before the first turn. For Codex it adds `emittedAtMs` to notifications, numbers its server requests, logs lines that are not JSON to stderr and skips them, and refuses a request before `initialize`, a second `initialize` and an unknown method with code `-32600`.

After the last step the fake agent reads stdin until it closes, then exits with the status `end` set, or 0. Any message in that time is a mismatch. A mismatch exits with status 3, and a problem with the fake agent's own options or transcript exits with status 2, so a test can tell both apart from the vendor's own status 1.

The fixtures live in `crates/angelia-fake-agent/transcripts/claude/` and `transcripts/codex/`, and the package installs them under `share/angelia-fake-agent/transcripts/`. The crate's tests drive the binary as a child process through every fixture and every branch, play the MCP permission server through a FIFO relay, check each line against the specifications, map the output to Item kinds, and check that the fixtures of each protocol together cover every kind in `angelia-protocol`.

## Consequences

The daemon and the VM and browser tests can run a whole session with no vendor account and no network, by putting a link named `claude` or `codex` on the path and naming a fixture in the environment. A vendor upgrade that changes the wire updates the specifications first and then the fixtures, and the checks in the tests catch a fixture that drifts from the specification they encode.

Scripts are strict. The daemon has to send what the transcript expects, in order, so a daemon change that adds or reorders a message also changes the fixtures it runs against. In exchange a test sees a precise mismatch instead of a silent difference.

A transcript cannot loop or share steps with another file, and the Codex fixtures repeat the same handshake. A later format version can add an include mechanism if the repetition becomes a burden, and the `format` field keeps old transcripts readable or makes them fail clearly.

The fake agent starts only stdio MCP servers, and it starts only the server that owns the prompt tool. A daemon that serves its permission tool another way needs the fake agent extended first.
