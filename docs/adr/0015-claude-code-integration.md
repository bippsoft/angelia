# 0015. Claude Code integration

- Status: Accepted
- Date: 2026-12-19

## Context

Anthropic's legal and compliance page at `code.claude.com/docs/en/legal-and-compliance` sets two rules that shape this integration. Developers building products, including products using the Agent SDK, should use API keys, and third parties may not route requests through Free, Pro, Max or Ultra plan credentials on behalf of users or intermediate Claude.ai credentials. The same page allows an end user to sign in to the unmodified Claude Code binary with their own subscription, provided the binary is not modified.

Two structured paths exist. The `claude` binary accepts `-p --input-format stream-json --output-format stream-json`, which holds a long-lived multi-turn session, and `--permission-prompt-tool` sends permission prompts to a named MCP tool. The `claude-agent-acp` adapter, package `@agentclientprotocol/claude-agent-acp`, speaks ACP but is built on the Agent SDK. The SDK's own control protocol has no public specification.

## Decision

The daemon supports both paths and keeps them isolated.

Subscription users get the unmodified `claude` binary in stream-json mode, running on their own daemon. The daemon hosts an MCP tool that receives permission prompts and turns them into approval requests, per [ADR 0019](0019-agent-permissions-and-approval-rules.md). The binary is pinned through Nix. On Linux the unmodified binary runs inside a `buildFHSEnv` wrapper, which provides the loader it expects without patching it, per [ADR 0032](0032-agent-binaries-from-llm-agents-nix.md).

API-key users, and enterprise gateway users, get `claude-agent-acp` through the generic ACP adapter that arrives in M2. The daemon refuses to start this path unless the session has an API key or gateway credential, and it never passes `claude` login state to it.

The coordinator never sees, stores or relays Claude.ai credentials on either path. Login happens on the daemon host, by the user, inside the binary.

## Consequences

The subscription path needs a Claude-specific stream-json parser in the daemon, mapped onto the Thread, Turn and Item model of [ADR 0008](0008-wire-protocol.md). The isolation rule is enforced in code and covered by a test. Anthropic's terms changed several times in 2026, so the legal page is re-checked when the pinned `claude` version is bumped. If Anthropic publishes the SDK control protocol or relaxes the SDK terms, this decision is revisited.
