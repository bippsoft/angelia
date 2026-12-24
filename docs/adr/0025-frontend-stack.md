# 0025. Frontend stack

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-23, the desktop app embeds the web build under ADR 0053

## Context

One React codebase serves the web client, the Tauri desktop app and, from M4, the Tauri mobile app. It renders the five standard surfaces of a harness: the session sidebar, agent chat, diff review, a terminal and a browser preview. The product also requires that every desktop action has a keyboard shortcut.

## Decision

The frontend uses Vite, TypeScript in strict mode and React 19. Routing uses TanStack Router, and server state uses TanStack Query over the generated protocol types in `packages/protocol`, described in [ADR 0008](0008-wire-protocol.md). Styling uses Tailwind, with Radix primitives through shadcn/ui. The raw terminal uses xterm.js, and file views use CodeMirror 6.

The diff library is chosen in a spike issue that compares `@git-diff-view/react` and `react-diff-view`. The spike is judged on inline comment anchoring, large-diff performance, phone-width rendering and theming.

Keyboard shortcuts come from a central command registry. Every user action is registered as a command with an identifier, and the shortcut map, the command palette and the help screen all read from that registry. An action that is not in the registry cannot be bound, so the shortcut requirement is enforced in code.

Shared components live in `packages/ui`, and the applications live in `apps/web`, `apps/desktop` and later `apps/mobile`, as set out in [ADR 0004](0004-monorepo-layout.md). `apps/desktop` holds no React code. It is a Tauri crate in its own Cargo workspace that embeds the build of `apps/web`, under [ADR 0053](0053-desktop-app.md).

## Consequences

The web client and both native clients share one component tree, so features land everywhere at once and differ only where native access is required, such as signing. The choice of diff library stays open until the spike reports. The command registry adds a small step to every new action, which is the cost of guaranteed keyboard coverage. The visual design of the chat surface is set separately in [ADR 0026](0026-chat-surface.md).
