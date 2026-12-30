# 0059. Interface design

- Status: Accepted
- Date: 2026-12-26
- Amended: 2026-12-26, details mode per user and the inspector state per device under ADR 0060
- Amended: 2026-12-26, departures of the first build in #120
- Amended: 2026-12-27, the new task button and its form under ADR 0068 in #55
- Amended: 2026-12-27, the twelve palettes checked against their sources and the default pair in #121
- Amended: 2026-12-28, the environment segment of the status line and the environment view under ADR 0073 in #61
- Amended: 2026-12-29, the model segment, the inspector footer and the composer under ADR 0087 in #59
- Amended: 2026-12-29, the Review tab opens the review view of ADR 0088 in #60
- Amended: 2026-12-29, the composer controls and Settings, Models and agents under ADR 0092 in #143

## Context

[ADR 0026](0026-chat-surface.md) gave the chat surface a terminal look with monospace type, a token theme and selectable glyph sets. [ADR 0048](0048-token-themes-glyph-sets-and-command-registry.md) set the theme format to thirteen color tokens and one font family, and defined the `unicode`, `nerd` and `ascii` glyph sets. [ADR 0058](0058-session-sidebar.md) draws each row of the session sidebar with a glyph from those sets.

The maintainer has since drawn the whole client in a design tool. The export of 2026-12-26 lives in `docs/design/`, and `docs/design/README.md` describes its files and how to read them. The design departs from the three records above. It uses a sans face for the interface and monospace only for code, twenty color tokens with three layers and three borders, icons from one sprite in place of glyph sets, an inspector column beside the chat, and a details mode. It also draws features that no ADR covers yet.

The design is the maintainer's own work, so the clean-room process of [ADR 0003](0003-clean-room-specifications.md) does not restrict copying from it. The client issues need to know which parts of it hold and which are open.

## Decision

**Status of the mockups.** `docs/design/` is a reference and not a specification. The general layout is supported, which is the three columns, the inspector and the status line. The color system is supported, which is the twenty tokens, the layering rule and the palette set. Details such as spacing, wording, the placement of a control and the contents of a view may change to fit the product. A change that departs from a mockup records the departure in the same change, in the ADR it amends when it contradicts one and otherwise in its commit message. The Main design is the one to build. The reference screens give content and behavior and are restyled with the Main tokens. Styles A and C are not kept.

**Shell.** The client has three full-height columns and nothing else at the top level.

- **Session column.** About 250 px wide, with a header that counts the tasks waiting on the user and holds the new task button, the session list of ADR 0058 and a footer with the host name. In Settings the column lists the settings sections.
- **Center column.** A header with the task title, its state and the tabs Chat, Review, Terminal, Preview, Repo, Agents and Settings, then the open view, then the status line. The status line shows the model, the branch or change id and the environment alert.
- **Inspector.** About 280 to 300 px wide, holding a section the open view may supply, then Waiting on you, then the Plan, and a footer with context use and cost. For a task in review, Waiting on you becomes the Before landing checklist. The inspector collapses to a 56 px rail, and in a narrow window it collapses first.

The headers of the three columns share one height. The approval card and the question card sit inside the chat column and never cover the inspector. The approval card offers the scopes of [ADR 0019](0019-agent-permissions-and-approval-rules.md), and its menu follows that record where a mockup differs.

**Color tokens.** A theme sets twenty color tokens. The table names each token as the theme format will name it, with the short name the mockups use.

| Token | Mockups | Use |
| --- | --- | --- |
| `background` | `--bg` | The page and the three columns |
| `layer_1` | `--l1` | Cards, panels and toolbars on the background |
| `layer_2` | `--l2` | Fields, buttons and quoted blocks on `layer_1` |
| `layer_3` | `--l3` | Chips and keys inside a `layer_2` element |
| `border_0` | `--b0` | Borders on the background |
| `border_1` | `--b1` | Borders on `layer_1` |
| `border_2` | `--b2` | Borders on `layer_2` |
| `foreground` | `--fg` | Text |
| `muted` | `--mu` | Muted text |
| `accent` | `--ac` | Accent fill |
| `on_accent` | `--onac` | Text on the accent fill |
| `accent_text` | `--at` | Accent-colored text |
| `selection` | `--sel` | Selected row fill |
| `success` | `--ok` | Success |
| `warning` | `--wa` | Warning |
| `danger` | `--er` | Danger |
| `added` | `--add` | Diff fill for added lines |
| `removed` | `--rem` | Diff fill for removed lines |
| `thinking` | `--th` | Thinking blocks |
| `warning_tint` | `--wabg` | Warning tint behind the approval card |

**Layering rule.** The rule follows IBM Carbon. A nested surface takes the next layer up from its container, and `layer_3` is the deepest. A border takes the token of the layer the element sits on. Dark palettes get lighter with each layer, while light palettes alternate between two values and rely on the border. Text and muted text reach a contrast of 4.5 to 1 against every layer they sit on. Issue #121 named those layers. Text sits on the background, the three layers and `selection`, and muted text sits on the same surfaces apart from `layer_3`. The chips and keys on `layer_3` take the text color, since muted text on `layer_3` falls below 4.5 to 1 in all eight dark palettes of the design export. `on_accent` reaches 4.5 to 1 on `accent` as well.

**Palettes.** Twelve palettes ship as built-in themes. They are `angelia-dark`, `oxocarbon-dark`, `oxocarbon-light`, `nord`, `catppuccin-mocha`, `gruvbox-dark`, `tokyo-night`, `clay-dark`, `clay-light`, `github-dark`, `github-light` and `angelia-light`, with their values in `docs/design/tokens/palettes.json`. `clay-dark` and `clay-light` are warm palettes with a clay accent and carry no third-party name. Most third-party palettes were written from memory during design, so each one ships only after [#121](https://github.com/bippsoft/angelia/issues/121) compares it with its upstream source and records that source and its license under [ADR 0002](0002-license-split.md).

Issue #121 made that comparison, and the twelve palettes now ship in `packages/ui/themes`. `packages/ui/themes/README.md` records the source, commit and license of each third-party palette and every value that departs from upstream or from `palettes.json`. A value the design raised to reach 4.5 to 1 keeps its raise. A value written from memory takes the upstream value, as do the GitHub palettes, which the design drew from the older Primer 7 scale. The design export keeps its values as exported.

**Default palette.** The default pair is `oxocarbon-dark` and `oxocarbon-light` for now, and the maintainer may change it. A device without a chosen palette applies the one that matches `prefers-color-scheme`. `angelia-dark` and `angelia-light` stay built-in themes and are no longer the default.

**Type.** A theme carries two font families. The interface face is IBM Plex Sans by default, and the code face is Geist Mono, used for code, diffs, paths and terminal text. The base size is 13 px with a line height of 1.5. `docs/design/tokens/fonts.json` lists eight other pairings, six of them monospace throughout, which keep the terminal look of ADR 0026 available. The coordinator serves HTML with `default-src 'self'`, so font files ship in the web build and their licenses fall under ADR 0002.

**Icons.** The 34 icons of `docs/design/icons/sprite.svg` replace the glyph sets. They are drawn on a 24 px grid with a 2 px stroke, round caps and joins and no fill, and the interface draws them at 15 px. A maintained icon package in the same style may replace the sprite if ADR 0002 allows its license. An icon is hidden from assistive technology, so a control that shows only an icon carries an accessible name. The task states of [ADR 0054](0054-tasks-and-their-lifecycle.md) map to icons as follows.

| Task state | Icon |
| --- | --- |
| created, preparing | dot |
| running | run |
| waiting | alert |
| review | eye |
| landing | up |
| landed | check |
| failed | x |

The unread mark of ADR 0058 is an 8 px square in the accent color.

**Details mode.** Details mode is off by default. Turning it on adds secondary text and key hints throughout the client, and it never changes the Plan. It is a global client setting with its switch in Settings, Appearance. [ADR 0060](0060-client-settings.md) stores it as the `details` setting of the user, so it follows the user to every client, and stores whether the inspector is shown per device, since a narrow window collapses it.

**Commands.** The registry of ADR 0048 gains two commands in the group `Layout`.

| Command | Shortcut | Action |
| --- | --- | --- |
| `details.toggle` | `Alt+D` | Turns details mode on or off |
| `inspector.toggle` | `Alt+I` | Shows or hides the inspector |

`theme.next` keeps `Alt+T`. `glyphs.next`, its shortcut `Alt+G` and the `glyphs.use.<name>` commands go away with the glyph sets. Browsers on Windows and Linux bind `Alt+D` to the address bar, so the issue that registers `details.toggle` checks that the page receives the key and records another binding as a departure if it does not.

**Composer.** The composer attaches files, mentions a file, dictates, switches between Build and Plan only, picks a model from a menu grouped by harness, sets the thinking level and sends. ADR 0026 requires each chat feature to work across Claude Code stream-json, the Codex App Server and ACP. The model menu, the thinking level and the Build and Plan only switch enter the product with the issue that builds each one, and that issue checks all three adapters and records any adapter that lacks the control. Attachments and dictation are open proposals.

**Views.** Each view takes its data from the ADR that owns it, such as diff review from [ADR 0049](0049-diff-viewer-library.md) and the repository views from [ADR 0052](0052-forge-trait-and-github-client.md). A view whose data no ADR covers waits for one.

**Open proposals.** The design draws the following without an ADR behind them. Each is decided in the issue beside it before the product builds it, and the spikes among them end in an ADR.

| Proposal | Issue |
| --- | --- |
| Agent definitions as a harness, a model, instructions and approval rules, where they are stored, and the agent builder with the model that runs it | [#122](https://github.com/bippsoft/angelia/issues/122) |
| Client settings that the ADRs fix as behavior or do not mention, and where settings are stored | [#123](https://github.com/bippsoft/angelia/issues/123) |
| The five agent tools with their own interface, `ask_user`, `set_task_summary`, `ready_for_review`, `reply_to_comment` and `request_rule` | [#124](https://github.com/bippsoft/angelia/issues/124) |
| Signing PIN handling in the native apps | [#125](https://github.com/bippsoft/angelia/issues/125) |
| File attachments in the composer | [#126](https://github.com/bippsoft/angelia/issues/126) |
| Dictation in the composer | [#127](https://github.com/bippsoft/angelia/issues/127) |

The waiting state shown while the local `gpg` takes the PIN belongs to [#64](https://github.com/bippsoft/angelia/issues/64). Whether the font and palette pickers stay in the status line once the defaults are chosen is also open, since they were added for testing. Issue #121 chose the default palette and left this question open. The status line keeps the palette button that runs `theme.next` and has no font picker, as #120 built it.

## Consequences

[#120](https://github.com/bippsoft/angelia/issues/120) implemented the shell, the twenty-token theme format with two font families, the icons, the two commands and the removal of the glyph sets. This record amends ADR 0026, ADR 0048 and ADR 0058, and each of those now describes the client as #120 built it. The font files and their licenses follow [ADR 0064](0064-font-files-in-the-web-build.md).

Issue #121 shipped the twelve palettes and the default pair. `packages/ui/src/builtin-themes.test.ts` checks the contrast and layering rules for every built-in theme in the `web-test` check, so a palette edit that breaks either rule fails CI. The `kbd` style of the shell changed from muted text to the text color to meet the rule on `layer_3`.

The first build departs from the Main mockups where the product has no data yet or the mockup left a case open.

- **Session column.** The new task button opens the form of [ADR 0068](0068-task-creation-flow.md) in the center column, which no mockup draws. A row names its task by the last segment of the repository path, since a task carries no title. The footer shows the connection to the coordinator, the user and Log out in place of the host name, because no Account section exists yet to hold logging out.
- **Center column.** Terminal, Preview, Repo and Agents are disabled tabs. Issue #60 enabled Review, which opens the review view of [ADR 0088](0088-review-view.md) for the open task and is disabled while no task is open. The status line shows the task's agent in place of the model, and it has no branch or change id, since a task carries neither yet. Issue #61 added the environment segment, which [ADR 0073](0073-environment-status-in-the-client.md) describes with the environment view it opens. The font picker is left out while the palette button stays and runs `theme.next`. In Settings the header reads Settings instead of the task title. Issue #59 replaced the agent with the model of the latest turn, which falls back to the agent until a turn reports one, under [ADR 0087](0087-composer-and-status-line.md). The branch or change id still waits for a message that reports it.
- **Inspector.** No view supplies a section yet. Waiting on you reads the task state alone, so a waiting task shows Answer the agent and a task in review shows Before landing with Review the change. The Plan shows that it has nothing yet. Issue #59 filled the footer with context use and cost under ADR 0087, which the status line also shows while the inspector is a rail. Below 1100 px the inspector collapses to its rail, showing it there lasts until the window changes width, and the stored choice is the one made in a wide window. Below 40 rem the columns stack and the inspector is hidden.
- **Settings.** Settings lists Appearance alone. Its font card names the one pair the build ships, with no picker, as ADR 0064 records. Issue #143 added Models and agents below Appearance under [ADR 0092](0092-composer-controls-and-models-and-agents.md), which also shows Thinking for new tasks and Mode for new tasks that the Chat mockup draws.
- **Composer.** Issue #143 added the Build and Plan only switch, the model menu and the thinking level under ADR 0092. The menu and the level are native selects, the menu lists the task's own harness, and the levels are the harness's own. Claude Code and Codex report all three controls, and an ACP agent reports none until its record checks them.
- **Details mode.** In a sidebar row the agent and the state label are secondary text. Without details the row keeps the state label for assistive technology only.
- **Archived tasks.** The state table gives archived no icon, so an archived task opened by its address shows the dot.
- **`Alt+D`.** Headless Chromium under Playwright delivers `Alt+D` to the page, so the binding stays. That test drives the page through the DevTools protocol and cannot show what a desktop browser's address bar takes first.

Every theme a deployment supplies through `packages.web.withThemes` must be rewritten to the twenty tokens, as ADR 0048 foresaw for any added token. The Nix build names each missing token, so the deployment learns of it before its users do.

The default look moves from a terminal to a conventional interface with keyboard control, so users who prefer a conventional interface are now served. An all-monospace pairing brings the terminal look back for users who want it.

The mockups do not render without the design tool's runtime, so later issues read them as source alongside the previews. The repository carries about 1.8 MB of mockups and preview images. treefmt formats none of the file types in `docs/design/`, so the export stays as exported apart from the removed styles and the palette rename.
