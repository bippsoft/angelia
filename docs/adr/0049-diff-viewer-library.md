# 0049. Diff viewer library

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0025](0025-frontend-stack.md) left the diff library to a spike comparing `@git-diff-view/react` and `react-diff-view`, judged on inline comment anchoring, large-diff performance, phone-width rendering and theming. Two issues build on the choice. #57 renders the `diff` Item of [ADR 0026](0026-chat-surface.md) inside edit cards with syntax highlighting and theme tokens, so one session holds many small diffs. #60 adds the review view with split and unified modes, inline comments kept as drafts and sent as one batch, and files marked viewed, so it renders whole task diffs and anchors comments to lines.

The protocol fixes the input. A `FileChange` in `angelia-protocol` carries the path, the change kind, an optional new path and a unified diff that starts at its first hunk header. It holds neither file headers nor file contents, so a library must render from hunks alone and cannot expand context beyond them.

Both libraries are MIT licensed. Every package either one brings into the bundle is MIT, Apache-2.0 or BSD-3-Clause, which the allow list in `deny.toml` admits. The facts below come from each project's npm metadata, README, published type declarations and repository history on this date, and from the trial that follows them.

**`@git-diff-view/react` 0.1.8.** It was released on 2026-10-15, its repository has commits up to 2026-12-09, and it has four contributors. Its version moved from 0.0.40 to 0.1.0 in March 2026. It anchors widgets and stored comments by side and line number, draws its own add button on hover, renders stored comments from an `extendData` map and ships a `DiffMultiSelectManager` for line ranges. It highlights with highlight.js through `lowlight`, and optionally with Shiki or Lezer. `@git-diff-view/lowlight` calls `createLowlight(all)` when its module loads, so all 192 highlight.js grammars enter the bundle even when another highlighter is registered. A file whose language is unset or unknown goes through `highlightAuto`, which tries every grammar, and a file over 2,000 lines is not highlighted. It offers a `light` and a `dark` theme, colored through custom properties under a `data-theme` selector and through `hljs-*` classes. Its state lives in `reactivity-store`, which brings `@vue/reactivity` into the bundle. Without wrapping, its split view draws the two sides as separate panes and equalizes the height of each row by measuring both sides with `getBoundingClientRect`.

**`react-diff-view` 3.3.3.** It was released on 2026-03-30, after releases in July 2025 and December 2024, and it has fifteen contributors. It has stayed on major version 3 since February 2023. It anchors widgets by change key, a string naming the change kind and line number, and `findChangeByOldLineNumber` and `findChangeByNewLineNumber` map a side and a line to that key. Gutter and code events report the change and the side, `selectedChanges` marks lines, `useChangeSelect` selects lines by click and `useTokenizeWorker` highlights in a worker. Its `tokenize` highlights through any object with a `highlight(text, language)` method that returns hast nodes. The README requires `refractor` 3 for that object, and `refractor` 3 depends on `prismjs` 1.27.0, which `pnpm audit` reports under advisory GHSA-x7hr-w5r2-h6wg, fixed in 1.30.0. Lines always wrap. Colors are documented `--diff-*` custom properties and token classes.

**Trial.** Both libraries ran in a scratch Vite 8.4 and React 19.3 project outside this repository, in `chromium_headless_shell-1255` from `playwright-driver.browsers`, on an Apple M6 with 24 GB. Two real diffs were split into `FileChange` shapes. The first is `vitejs/vite` from `v6.0.0` to `v6.1.0`, 314 files and 26,838 diff lines of mixed edits. The second is commit `4d04758` of this repository, 21 files and 45,579 diff lines, most of them one generated JSON file of 31,383 lines. Every file was mounted at once with highlighting on, which is the worst case for #60. `@git-diff-view` received prebuilt `DiffFile` instances with wrapping on, its fastest configuration in the trial. `react-diff-view` highlighted through `lowlight` with the same 2,000-line limit. Times run from the start of parsing to the first frame after React commits, and each is the median of three runs after a warm-up.

| Measure | `@git-diff-view/react` | `react-diff-view` |
| --- | --- | --- |
| vite, split | 2.23 s | 0.68 s |
| vite, unified | 1.70 s | 0.54 s |
| `4d04758`, split | 2.36 s | 0.59 s |
| `4d04758`, unified | 2.00 s | 0.54 s |
| DOM elements, vite, split | 503,367 | 150,747 |
| JS heap, `4d04758`, split | 720 MB | 169 MB |
| Adding one comment to the largest file | 135 to 338 ms | 41 to 154 ms |
| Added to a minified bundle beside React, gzip | 347 kB | 33 kB with one grammar, 76 kB with 37 |

Without wrapping, the split view of `@git-diff-view` took 9.5 s on the vite diff and held 1.17 GB of heap on `4d04758`. In single runs, leaving the language unset for files without a known extension added about 9 s through `highlightAuto`. Both libraries ran under React 19.3 with no console errors.

Both rendered one file at 390 px wide in unified view with wrapped lines and a comment row, and the default gutter of `react-diff-view` is wider at that width. Neither parses a bare hunk. `@git-diff-view` yields no lines and `react-diff-view` throws, and both accept the diff once `--- a/<path>` and `+++ b/<path>` lines are prefixed. Neither virtualizes rows, so each renders every line it is given.

## Decision

Diff views in the web client use `react-diff-view`, from 3.3.3, for the inline diffs of #57 and the review view of #60. This settles the choice that ADR 0025 left open.

**Highlighting.** `tokenize` receives an adapter over `lowlight` 3 whose `highlight` returns the `children` of `lowlight.highlight(language, text)`. The client registers the highlight.js grammars it needs one by one, never `common` or `all`, and it depends on neither `refractor` nor `prismjs`. The language comes from the file extension, and a file with no registered language or more than 2,000 lines renders without highlighting.

**Input.** The client builds the text it passes to `parseDiff` from a `FileChange` by prefixing `--- a/<path>` and `+++ b/<new path>`, with `/dev/null` on the side that an added or deleted file lacks.

**Comment anchors.** A draft comment is anchored to the file path, a side and a line number on that side, with an optional first line when it covers a range. This is the shape of a GitHub pull request review comment. The view maps each anchor to a change key with `findChangeByOldLineNumber` or `findChangeByNewLineNumber` when it renders, and passes the comment through `widgets`. The key is never stored, since it is derived from the parsed diff.

**Theming.** The token theme of ADR 0026 sets the documented `--diff-*` custom properties and colors the `hljs-*` classes. The library's stylesheet is imported once and overridden there.

**Dependencies.** The issue that first renders a diff adds `react-diff-view`, `lowlight` and `highlight.js` to the package that holds the component. Every package they bring is MIT, Apache-2.0 or BSD-3-Clause, so `web-licenses` needs no new exception. This record adds no dependency.

`@git-diff-view/react` is not adopted. On the same diffs it painted three to four times slower, built three times as many elements and held four times the heap. It adds 347 kB gzipped to the bundle, most of it grammars that cannot be left out.

## Consequences

The chat and the review view share one renderer. In the trial a large task diff painted in under a second, and the chat pays about 33 kB gzipped for the component plus the grammars it registers.

Angelia owns more of the review interaction. `react-diff-view` draws no add-comment button and offers no range selection by drag, so #60 builds both from gutter events and `selectedChanges`. Both go through the command registry of ADR 0025, which makes them reachable from the keyboard. Wrapping cannot be turned off, so a long line wraps in both modes.

Neither library virtualizes rows. #60 therefore mounts a file's diff only when it nears the viewport, and it keeps a file above a size threshold collapsed until it is opened. Highlighting stays on the main thread until a profile shows the need for `useTokenizeWorker`.

`react-diff-view` releases about once a year, and its own highlighting path is tied to `refractor` 3. The adapter depends only on the `highlight` contract of `tokenize`, so an upgrade of `react-diff-view` runs the diff tests of #57 and #60 before it lands. The package's type declarations import types from `refractor`, which resolve to `any` under `skipLibCheck`, so the adapter declares its own type.

The client holds two grammar sets, since file views use CodeMirror 6 with Lezer under ADR 0025 and diffs use highlight.js. The token theme maps its colors onto both class sets.

A diff from the protocol carries no file contents, so the view cannot expand context beyond the hunks. Expanding it needs the file from the daemon, which `expandFromRawCode` can then merge into the hunks.
