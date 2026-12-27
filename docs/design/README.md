# Angelia interface design

This directory holds the interface design exported on 2026-12-26 from the design canvas "Angelia interface mockups", version `1798335629-e0d9`. It is the reference for the client issues. It is a set of mockups and not application code.

[ADR 0059](../adr/0059-interface-design.md) records what the design decides, which parts are supported and which proposals stay open. Read this file first, then `previews/`, then the mockup sources a change needs.

## Status of the mockups

- **Main design.** The files listed under Main design below are the ones to build. ADR 0059 supports their layout and color system, while details may change to fit the product. A change that departs from a mockup records the departure in the same change.
- **Reference screens.** Login, the command palette, mobile, the agent tool cards, the environment states and the layering sheet are drawn in an older, denser style. Use them for content and behavior, and restyle them with the tokens and components of the Main design.
- **Styles A and C.** The two alternate styles stayed out of the repository, along with their entries in `mockups/canvas.json`. Preview 05 still shows `A-Workspace.dc.html` beside three Settings screens.

## Contents

| Path | Content |
| --- | --- |
| `mockups/*.dc.html` | One file per artboard, holding markup, CSS and a small script |
| `mockups/canvas.json` | The canvas index with artboard titles, sizes, positions and pages |
| `previews/*.png` | Rendered artboards at about 0.64 scale, up to four per image, labeled by file name |
| `tokens/palettes.json` | The 12 palettes as token maps, with the meaning of each token |
| `tokens/fonts.json` | The 9 font pairings |
| `tokens/tokens.css` | The same palettes and fonts as the CSS rules the mockups use |
| `icons/sprite.svg` | The 34 icons as SVG symbols |

### Reading a `.dc.html` file

The files need the design tool's runtime, `support.js`, which is not included, so they do not render when opened directly. Read them as source.

- **`<helmet>`** holds the `<style>` block and the font links, and the markup follows it.
- **`{{name}}`** is a value from the script's `renderVals()`.
- **`<sc-if value="{{x}}">`** renders its children when `x` is true.
- **`<sc-for list="{{xs}}" as="x">`** repeats its children.
- **`<dc-import name="M-Toggle" ...>`** places another file as a component.
- **The script** at the end is a class with `state` and `renderVals()`. It shows which controls are interactive and what they change.
- **`data-props`** on the root lists the artboard's properties, and `showDetails` turns details mode on for that artboard.

All names, numbers, hashes, times and prices in the mockups are sample data. `[YOUR NAME]`, `[YOUR HOST]`, `[YOUR KEY ID]` and similar are placeholders.

### Previews

Previews 01 to 05 show the exported version. Previews 08 to 11 were captured a few versions earlier, and the files they show did not change afterwards. Previews 06 and 07 showed only Styles A and C and were left out, so the numbering has a gap.

All previews use the default palette with details off. IBM Plex Sans could not load where they were captured, so interface text appears in a stand-in sans face, while Geist Mono is correct. Preview 08 predates the palette rename and labels Clay Dark and Clay Light by their earlier names. No control in any mockup was click-tested, and only default states were looked at.

## Main design

### Shell

Every view has the same three full-height columns and nothing else at the top level.

1. **Left panel, about 250 px.** A header row holds "Sessions", the count of tasks waiting on the user and a new task button. The session list follows with one state icon per task and an unread mark, then a footer with the host name. In Settings this panel lists the settings sections instead, with a back button.
2. **Center.** A header row holds the task title and state and seven tabs, which are Chat, Review, Terminal, Preview, Repo, Agents and Settings. The view follows, then a status line with the model, the branch or change id, the environment alert, the font picker and the palette button.
3. **Inspector, about 280 to 300 px, collapsible.** A header row holds "Inspector", the count waiting and a hide button. Sections follow, then a footer with context use and cost. Collapsed, the inspector is a 56 px rail with a show button and the count.

The inspector sections run from top to bottom.

- **View section.** This section is optional and comes from the open view. Sign supplies Signer and Landing, Agents the agent draft, Repo the issues and workflow runs, Environment the other states, and each Settings section a preview or summary.
- **Waiting on you.** Links to the pending approval, question and environment alert. For a task in review this is the Before landing checklist instead.
- **Plan.** Phases and steps with progress. The plan shows in full when the view supplies no section and folds to the current step with "Show all steps" when it does. Details mode never changes the plan.

The header rows of the three columns share one height of 57 px.

### Views

| File | View |
| --- | --- |
| `Main.dc.html` | Chat with messages, tool cards with an inline diff, the question card, the approval card and the composer |
| `Review.dc.html` | Diff review with a file list in folders, a unified diff, line comments, Send and Sign and land |
| `Terminal.dc.html` | The user's shell in the task environment, plus a read-only tab of agent output |
| `Preview.dc.html` | Browser preview with an address bar, the forwarded port, a Desktop and Phone switch and a console |
| `Repo.dc.html` | Repository list view with pull requests, checks, landing and the conversation |
| `Board.dc.html` | Repository board view with Backlog, Todo, In progress, Review and Done |
| `Agents.dc.html` | The agent list and the agent builder conversation |
| `Sign.dc.html` | Sign and land with the parsed payload, the full diff and the raw payload |
| `SignStates.dc.html` | The eight states of the Signer panel, including PIN entry |
| `Env.dc.html` | Task environment with the `.envrc` change alert, its source and the build facts |
| `Settings.dc.html` | Settings, Appearance, with details mode, palette and font |
| `SettingsChat.dc.html` | Settings, Chat |
| `SettingsModels.dc.html` | Settings, Models and agents |
| `SettingsRules.dc.html` | Settings, Approval rules |
| `SettingsSigning.dc.html` | Settings, Signing |
| `SettingsEnv.dc.html` | Settings, Environment |
| `SettingsKeys.dc.html` | Settings, Keyboard |
| `SettingsAccount.dc.html` | Settings, Account and passkeys |
| `M-Kit.dc.html` | The component and icon sheet |
| `M-Toggle`, `M-Seg`, `M-Check`, `M-Options` | The four small components |

On the board, an issue is in Review when an open pull request is linked to it.

### Behavior to keep

- **Approval card.** The card sits inside the chat column and never across the inspector. The working directory and the rule's scope are always visible. The actions are Approve once, Allow for and Deny, and the Allow for menu offers until this task ends, in this directory and always in this repository. [ADR 0019](../adr/0019-agent-permissions-and-approval-rules.md) sets the scopes, so the menu follows that record where the two differ.
- **Question card.** Options with one marked Recommended, then Answer and Skip.
- **Composer.** The composer attaches files as removable chips, mentions a file, dictates, switches between Build and Plan only, picks a model from a menu grouped by harness, sets the thinking level to Off, Low, Medium or High, and sends. The agent builder uses the same composer. ADR 0059 lists which of these controls are open.
- **Landing.** "Sign and land" is disabled and reads "Sign and land · 2 to clear" while Before landing items are open.
- **Environment.** The snowflake icon means the environment and nothing else. A changed `.envrc` raises one alert, which is a status line segment that opens the Environment view.
- **Details mode.** Details mode is off by default. Turning it on adds secondary text and key hints everywhere. The switch is in Settings, Appearance, with the shortcut `Alt+D`, and it is not in the header. In the markup, content shown only in details mode is wrapped in `<sc-if value="{{details}}">`.
- **Settings.** Palette, font, details mode and inspector state are global in the client. In the mockups each artboard keeps its own copy, so they reset between artboards.

### Signing PIN

`SignStates.dc.html` and `MobileSignStates.dc.html` show the states. They are proposals. The waiting state for the local `gpg` belongs to [#64](https://github.com/bippsoft/angelia/issues/64), and the PIN handling of the native apps to the spike [#125](https://github.com/bippsoft/angelia/issues/125).

- **Local `gpg` in M1.** GnuPG's own prompt takes the PIN. Angelia shows a waiting state and reports GnuPG's error, including the case where no graphical prompt exists.
- **Direct to the key in M4.** The native app takes the signing PIN after the payload review, reads the tries left from the key first, uses the PIN for one signature and wipes it. The web client has no PIN field, nothing caches or logs the PIN, and Angelia never asks for the admin PIN or the reset code.
- **Mobile.** The user enters the PIN first and then holds the key to the phone, as in [ADR 0024](../adr/0024-mobile-stack.md).

The retry count of three comes from the OpenPGP card specification as remembered and has not been checked against a device.

## Tokens

### Color and layering

Each palette sets twenty tokens, listed in `tokens/palettes.json`. The layering rule follows IBM Carbon. A nested surface takes the next layer up from its container, and a border comes from the layer the element sits on.

| Token | Use |
| --- | --- |
| `--bg` | The page and the three shell columns |
| `--l1` | Cards, panels and toolbars placed on `--bg` |
| `--l2` | Fields, buttons and quoted blocks placed on `--l1` |
| `--l3` | Chips and keys inside an `--l2` element, the deepest level |
| `--b0`, `--b1`, `--b2` | Borders on `--bg`, `--l1` and `--l2` |
| `--fg`, `--mu` | Text and muted text |
| `--ac`, `--onac`, `--at` | Accent fill, text on the accent and accent text |
| `--sel` | Selected row fill |
| `--ok`, `--wa`, `--er` | Success, warning and danger |
| `--add`, `--rem` | Diff fills for added and removed lines |
| `--th` | Thinking |
| `--wabg` | Warning tint fill behind the approval card |

Dark palettes get lighter with each layer. Light palettes alternate between two values and rely on the border.

The 12 palettes are Angelia Dark, Oxocarbon Dark, Oxocarbon Light, Nord, Catppuccin Mocha, Gruvbox Dark, Tokyo Night, Clay Dark, Clay Light, GitHub Dark, GitHub Light and Angelia Light. The mockups use Angelia Dark as the default, and the default that ships is chosen in [#121](https://github.com/bippsoft/angelia/issues/121). Only Oxocarbon Dark was compared with its source during design, and #121 checks every third-party palette against its upstream source before it ships.

### Type

The default pair is IBM Plex Sans for the interface and Geist Mono for code, diffs, paths and terminal text, at a base size of 13 px with a line height of 1.5. `tokens/fonts.json` holds eight other pairings.

### Icons

`icons/sprite.svg` is drawn on a 24 px grid with a 2 px stroke, round caps and joins and no fill, and the interface draws it at 15 px. The 34 names are check, x, plus, chev, down, up, alert, dot, run, branch, file, chat, board, repo, shield, list, env, pencil, info, keys, eye, lock, search, todo, send, term, globe, reload, clip, mic, think, bot, sliders and at.

The icons were drawn for these mockups in the style of a common open icon set. A maintained icon package in the same style may replace them.

| Icon | Task state |
| --- | --- |
| alert | Waiting on you |
| eye | Ready for review |
| run | Working |
| dot | Pending or preparing |
| up | Landing |
| x | Failed |
| check | Done |

### Components

| Component | Properties |
| --- | --- |
| `M-Toggle` | `label`, `on` and `onChange`, drawn as a pair of on and off buttons rather than a sliding switch |
| `M-Seg` | `options` as a comma-separated list and `value`, for a segmented choice |
| `M-Check` | `label`, `checked`, `tone` as normal or warn, and `onChange` |
| `M-Options` | `options`, `value` and `recommended`, for numbered option rows |

A primary button has the accent fill, a secondary button a layer fill with a border, and a danger button danger-colored text. A target is at least 32 px in dense rows and 44 px for primary actions.

## Decisions and open questions

ADR 0059 records the decisions this design makes and the ADRs it amends. Its list of open proposals links an issue for each, and the default palette stays open until #121 chooses it.

## Not designed yet

- **Split diff mode.** The Unified and Split switch exists, and only Unified is drawn.
- **Reference screens in the Main style.** Login, the command palette, the mobile screens, the agent tool cards and the environment state sheet are drawn only in the older style.
- **Empty, loading and error states.** Most views show only their populated state.
- **Narrow windows.** The layout is drawn at 1440 by 900 px, and the inspector is meant to collapse first when space runs out.

## Reference screens

| File | Content |
| --- | --- |
| `Login.dc.html` | First-run owner setup, login and the passkey list |
| `Palette.dc.html` | The command palette and the shortcut list in a light palette |
| `Tools.dc.html` | Proposed agent tools with their own interface |
| `EnvStates.dc.html` | Environment status in eight project configurations |
| `Layering.dc.html` | The layering model and the proposed token change |
| `MobileReview.dc.html`, `MobileSign.dc.html`, `MobileSignStates.dc.html` | Mobile review and signing |
| `Themes.dc.html` | All 12 palettes with swatches and samples |
