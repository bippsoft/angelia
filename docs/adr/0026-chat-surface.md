# 0026. Chat surface

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-26, interface and code faces, icons in place of glyph sets, the inspector and the composer under ADR 0059
- Amended: 2026-12-26, thinking blocks, inline diffs and failed tool cards as settings of the user under ADR 0060
- Amended: 2026-12-28, messages, tool cards and thinking blocks as #56 built them under ADR 0077
- Amended: 2026-12-29, inline diffs and the todo tree as #57 built them under ADR 0084
- Amended: 2026-12-29, the approval dock and the ask form as #58 built them under ADR 0086
- Amended: 2026-12-29, the status line and the composer with history search as #59 built them under ADR 0087
- Amended: 2026-12-29, the composer's model menu, thinking level and Build and Plan only switch as #143 built them under ADR 0092

## Context

Agents render as structured chat rather than terminal panes, since the adapters in [ADR 0015](0015-claude-code-integration.md) and [ADR 0016](0016-codex-integration.md) deliver structured events. The chat surface needs a visual language. We chose a terminal-styled design studied through the clean-room process in [ADR 0003](0003-clean-room-specifications.md). It suits a keyboard-first product and renders the same at phone width.

Every chat feature must be normalized across Claude Code stream-json, the Codex App Server and ACP, so each feature carries a cost in every adapter.

## Decision

The chat surface is a terminal look built from real DOM elements. It uses monospace type, a token-based theme, selectable glyph sets, one-line tool cards and a segmented status line, and it is driven from the keyboard through the command registry in [ADR 0025](0025-frontend-stack.md). Text stays selectable and accessible. Themes are defined in our own token set, loaded from JSON, and can also be declared in Nix. xterm.js is used only for the raw terminal surface.

The first slice contains:

- tool cards that show a status glyph, the tool and its target, and expand to show output
- inline diffs inside edit cards
- a toggle for thinking blocks
- a todo tree grouped by phase
- an approval dock, described in [ADR 0019](0019-agent-permissions-and-approval-rules.md)
- an inline form for agent questions, which carries the agent's recommended answer preselected
- a status line showing model, branch, context use and cost, where ADR 0059 moves context use and cost to the inspector footer
- a composer with history search

**Amendment under ADR 0059.** [ADR 0059](0059-interface-design.md) supersedes the monospace type and the selectable glyph sets of this record. The interface uses a sans face and keeps a monospace face for code, diffs, paths and terminal text, and icons from one sprite replace the glyph sets. The approval dock is a card inside the chat column, and an inspector column beside the chat holds the plan, the items waiting on the user, context use and cost. The composer controls ADR 0059 draws are each checked across Claude Code, Codex and ACP by the issue that builds them, as this record requires. Issue #120 built the faces, the icons and the inspector column, and the cards and the composer take this form as the issues that build them land.

**Amendment under ADR 0060.** [ADR 0060](0060-client-settings.md) makes the toggle for thinking blocks the `thinking_blocks` setting of the user, on by default, with each block folded until opened. Inline diffs show in edit cards unless the user turns off `inline_diffs`, and then the diff opens with the card as tool output does. A failed tool card opens by itself unless the user turns off `open_failed_tools`. ADR 0060 records the check of the composer controls across the three adapters.

**Amendment under ADR 0077.** Issue #56 built the messages, the tool cards and the thinking blocks as [ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) describes. Each item status colors its card with its own token, a card opens and closes from its head, and the command `thinking.toggle` on `Alt+H` shows or hides thinking blocks. Agent messages show as plain text until a Markdown renderer is chosen. Inline diffs show without syntax highlighting until #57.

**Amendment under ADR 0084.** Issue #57 built the inline diffs and the todo tree as [ADR 0084](0084-inline-diffs-and-the-todo-tree.md) describes. Each file of an edit card is highlighted by the grammar of its extension in the theme's tokens. The plan shows once, as a tree of its latest revision grouped by phase, a step that a revision leaves out unfinished is abandoned, and a plan of more than eight steps folds to its current steps.

**Amendment under ADR 0086.** Issue #58 built the approval dock and the ask form as [ADR 0086](0086-approval-dock-and-ask-form.md) describes. Each waiting request of the open task is a card at the foot of the chat. An approval card offers Once and each target the daemon offers, with Remember for the repository, and Approve on `Alt+Y` and Deny on `Alt+X` send the chosen scope. A question form preselects the agent's recommended choices and takes single choice, multiple choice and text answers.

**Amendment under ADR 0087.** Issue #59 built the status line and the composer as [ADR 0087](0087-composer-and-status-line.md) describes. The status line shows the model of the latest turn and the environment, and it shows no branch, since a task carries none. Context use and cost show in the inspector footer, and on the status line while the inspector is a rail. Enter sends a prompt as a `turn/start`, Stop interrupts the turn in progress, and the arrow keys and `composer.history` on `Alt+P` search the open thread's prompts and the prompts the device sent.

**Amendment under ADR 0092.** Issue #143 built the composer's Build and Plan only switch, model menu and thinking level as [ADR 0092](0092-composer-controls-and-models-and-agents.md) describes. Each shows only where `harness/list` reports it for the task's harness, and a prompt carries only the choices the user changed. Claude Code and Codex report all three, and an ACP agent reports none until its record checks them.

Later milestones add a subagent roster with per-agent cards, rewind and branching session navigation, effort cycling, a color-blind palette, and handoff to `$EDITOR`, which only the desktop client can offer. A permissive approval mode as the default and shared guest sessions are not adopted.

## Consequences

Each Item type in the protocol needs a renderer and a fixture in `angelia-fake-agent`, so every card is testable without a vendor login, as [ADR 0028](0028-testing-strategy.md) requires. The shared styling makes the web, desktop and mobile clients look the same. Under ADR 0059 the default look is a conventional interface with keyboard control, and an all-monospace font pairing keeps the terminal look available.
