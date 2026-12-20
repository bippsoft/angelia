# 0026. Chat surface

- Status: Accepted
- Date: 2026-12-19

## Context

Agents render as structured chat rather than terminal panes, since the adapters in [ADR 0015](0015-claude-code-integration.md) and [ADR 0016](0016-codex-integration.md) deliver structured events. The chat surface needs a visual language. We chose a terminal-styled design studied through the clean-room process in [ADR 0003](0003-clean-room-specifications.md). It suits a keyboard-first product and renders the same at phone width.

Every chat feature must be normalised across Claude Code stream-json, the Codex App Server and ACP, so each feature carries a cost in every adapter.

## Decision

The chat surface is a terminal look built from real DOM elements. It uses monospace type, a token-based theme, selectable glyph sets, one-line tool cards and a segmented status line, and it is driven from the keyboard through the command registry in [ADR 0025](0025-frontend-stack.md). Text stays selectable and accessible. Themes are defined in our own token set, loaded from JSON, and can also be declared in Nix. xterm.js is used only for the raw terminal surface.

The first slice contains:

- tool cards that show a status glyph, the tool and its target, and expand to show output
- inline diffs inside edit cards
- a toggle for thinking blocks
- a todo tree grouped by phase
- an approval dock, described in [ADR 0019](0019-agent-permissions-and-approval-rules.md)
- an inline form for agent questions, which carries the agent's recommended answer preselected
- a status line showing model, branch, context use and cost
- a composer with history search

Later milestones add a subagent roster with per-agent cards, rewind and branching session navigation, effort cycling, a colour-blind palette, and handoff to `$EDITOR`, which only the desktop client can offer. A permissive approval mode as the default and shared guest sessions are not adopted.

## Consequences

Each Item type in the protocol needs a renderer and a fixture in `angelia-fake-agent`, so every card is testable without a vendor login, as [ADR 0028](0028-testing-strategy.md) requires. The terminal styling makes the web, desktop and mobile clients look the same. Users who prefer a conventional GUI are not served by this design.
