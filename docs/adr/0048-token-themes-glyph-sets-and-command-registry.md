# 0048. Token themes, glyph sets and the command registry

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-24, task state and unread glyphs under ADR 0058
- Amended: 2026-12-26, twenty color tokens, two font families, twelve palettes, icons in place of glyph sets and two layout commands under ADR 0059
- Amended: 2026-12-26, the palette as a setting of the user, the stored theme as a device cache and user shortcuts under ADR 0060
- Amended: 2026-12-27, twelve built-in themes and the Oxocarbon pair as the default under #121

## Context

[ADR 0026](0026-chat-surface.md) gives the chat surface monospace type, a token theme loaded from JSON that Nix can also declare, and selectable glyph sets. [ADR 0025](0025-frontend-stack.md) requires a central command registry that the shortcut map, the command palette and the help screen all read. [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md) left the shell on one stylesheet of custom properties and expected Tailwind, shadcn/ui and the token themes with #52.

Three facts constrain the design. The coordinator sends `Content-Security-Policy: default-src 'self'` with HTML, which refuses a generated `<style>` element and permits styles set from script through the CSSOM. The coordinator serves any file in its web directory, so a file added to the build reaches the client with no change to the coordinator. The desktop app of #62 wraps the same React code in Tauri, so the tokens and the registry cannot read browser globals such as `window`, `location` or `localStorage`.

## Decision

**Tokens.** A theme is a JSON object with `id`, `name`, `scheme`, `colors` and `font`. `scheme` is `dark` or `light`. `colors` sets the twenty tokens of [ADR 0059](0059-interface-design.md), which are `background`, `layer_1`, `layer_2`, `layer_3`, `border_0`, `border_1`, `border_2`, `foreground`, `muted`, `accent`, `on_accent`, `accent_text`, `selection`, `success`, `warning`, `danger`, `added`, `removed`, `thinking` and `warning_tint`. Every color is a hex color. `font` holds `interface` and `code`, which are CSS font-family lists for the interface face and the code face, `size` from 10 to 32 pixels and `line_height` from 1 to 3. `parseTheme` in `@angelia/ui` refuses a missing token, an unknown key, a color that is not hex and a font family holding `;`, `{`, `}`, `<`, `>` or a backslash. A misspelled token fails, and no value can end its declaration. `applyTheme` sets `--color-<token>`, `--font-interface`, `--font-code`, `--font-size`, `--line-height` and `color-scheme` on the root element through the CSSOM, and writes the theme id to `data-theme`. This record first set thirteen tokens with one `surface`, one `border` and one `font.family`. Issue #120 replaced that format with the one above, so a theme in the old format fails on its first unknown key.

**Built-in and supplied themes.** The twelve palettes of ADR 0059 ship in `packages/ui/themes` and are part of every build. `BUILTIN_THEMES` in `@angelia/ui` lists them in the order `theme.next` steps through, which starts with the default pair. `packages/ui/themes/README.md` records the upstream source and license of each third-party palette and each value that departs from `docs/design/tokens/palettes.json`, and the web build copies the license texts to `licenses/palettes/`. This record first shipped `angelia-dark` and `angelia-light` alone. A deployment adds themes with `packages.web.withThemes`, which takes a list of attribute sets in the token format or paths to JSON files. It checks them by running `packages/ui/src/check-themes.ts` under Node, which uses the same parser as the client, and writes them as `themes.json` beside `index.html`. A theme the client would refuse fails the Nix build. A supplied theme may not reuse a built-in id. An operator points `settings.webDir` of the coordinator module at the result. The client fetches `/themes.json` at start, and a missing file means the build carries no supplied themes. The `web-themes` flake check builds one supplied theme through `withThemes` and checks that the build carries each palette license.

**The chosen theme.** The client stores the chosen theme whole in `localStorage` under `angelia.theme`, so a supplied theme applies before the first paint. Once `themes.json` loads, the stored theme is replaced by its current version, or by the built-in theme of its scheme when the deployment no longer supplies it. Without a stored choice the client follows `prefers-color-scheme` and applies the default theme of that scheme. `DEFAULT_THEMES` in `@angelia/ui` names `oxocarbon-dark` and `oxocarbon-light`, the pair #121 chose for now, which may change. `angelia-dark` and `angelia-light` stay built-in themes and are no longer the default. The choice belongs to the browser and not to the account. Details mode and the inspector of ADR 0059 are stored the same way, `angelia.details` as a boolean and `angelia.inspector` as `"shown"` or `"hidden"`. [ADR 0060](0060-client-settings.md) supersedes the sentence on the browser. The chosen palette becomes the `palette` setting of the user, stored on the coordinator, and `angelia.theme` stays on the device as the cache that applies before the first paint. An unset `palette` keeps the `prefers-color-scheme` rule. Until the settings issue of ADR 0060 lands, this paragraph stays in force, and ADR 0060 names these keys for its migration.

**Icons.** This record first defined three glyph sets, `unicode`, `nerd` and `ascii`, which named the same 26 glyphs, with `Symbols Nerd Font Mono` at the end of the default font list and the choice stored under `angelia.glyphs`. [ADR 0059](0059-interface-design.md) replaced them with the 34 icons of `docs/design/icons/sprite.svg`, and issue #120 removed the sets, the font fallback and the setting. `ICONS` in `@angelia/ui` holds each icon as its SVG shapes, and `Icon` draws one at 15 px and hides it from assistive technology. The client deletes a stored `angelia.glyphs` at start.

**Command registry.** `CommandRegistry` in `@angelia/ui` holds every user action. A command has a dotted lowercase id such as `session.logout`, a title, a group, an optional shortcut, an optional `enabled` predicate and a `run` function. `register` returns the function that removes what it added, so a screen registers its commands in an effect and they live as long as the screen is mounted. A repeated id or a shortcut that another command holds throws, and nothing from that call is added.

- **Shortcut syntax.** Modifiers and one key are joined by `+`, as in `Mod+K` or `Alt+Shift+Q`. `Mod` is Command on Apple platforms and Control elsewhere, and the app passes the platform to the registry.
- **Matching.** A printable symbol such as `?` is matched by its character, and Shift is neither written nor compared. With Option held on a Mac the physical key decides, since Option turns letters into other characters. Key repeats are ignored.
- **Text fields.** While focus is in a text field, only shortcuts with Control, Alt or Meta apply, so typing `?` in a field stays text.
- **Palette and list.** `Mod+K` opens the palette, which lists and filters every enabled command. `?` opens the shortcut list that `shortcutList()` generates, one table per group in the order groups first registered. A command without its own shortcut is reached through the palette, so every action stays reachable from the keyboard.
- **Dialogs.** Both use the platform `<dialog>` through `showModal`, which keeps focus inside and closes on Escape.

The first commands and their default shortcuts are these.

| Command | Shortcut |
| --- | --- |
| `palette.open` | `Mod+K` |
| `help.shortcuts` | `?` |
| `theme.next` | `Alt+T` |
| `theme.use.<id>` | palette only |
| `session.logout` | `Alt+Shift+Q` |
| `connection.retry` | `Alt+R` |
| `details.toggle` | `Alt+D` |
| `inspector.toggle` | `Alt+I` |

The defaults avoid Control and Command combinations that browsers keep for themselves, such as `Ctrl+T` and `Ctrl+W`, which a page cannot intercept. `Mod+K` is the one exception.

ADR 0059 added `details.toggle` and `inspector.toggle` in the group `Layout`, and `glyphs.next` on `Alt+G` and `glyphs.use.<name>` left with the glyph sets. Issue #120 made both changes, and the shell registers the two commands while it is mounted.

**Styling.** Tailwind and shadcn/ui do not enter with this change. The shell stylesheet reads the token properties directly, and no JavaScript dependency is added. The token properties are plain CSS custom properties, so a later Tailwind theme can map its names onto them without changing a theme file. Tailwind and shadcn/ui arrive with the first component that needs a Radix primitive.

## Consequences

The web client and the desktop app share the token format, the icons and the registry, since `@angelia/ui` reads no browser global. The desktop app of #62 passes its own platform and storage, while `apps/web/src/commands.ts` and `apps/web/src/appearance.ts` hold the browser wiring. ADR 0060 names that storage, which is `client.json` in the app's configuration directory, reached through two commands of the app.

Adding a color token is a breaking change for supplied themes, since every theme must set every token. The Nix build reports the missing token, so a deployment learns of it before its users do. Hex colors rule out named colors and gradients in themes.

Every new action costs one command entry. A shortcut conflict throws when the second screen mounts, so it shows in development and in the Playwright tests, not only in use.

The registry has no rebinding yet. User bindings would replace the default shortcut of a command by id, and the conflict check already covers them. ADR 0060 adds them as the `shortcuts` setting of the user. An override replaces the default by id, a default that collides with another command's override is left unbound, and the throw stays for two colliding defaults.

The unit tests of `@angelia/ui` run in the `web-test` check, and `apps/web/e2e/commands.spec.ts` drives the palette, the shortcut list, the theme commands through all twelve built-in themes, the default theme of each color scheme, a theme served as `themes.json`, the palette licenses and the default fonts in the `web-e2e` check. `apps/web/e2e/layout.spec.ts` drives the two layout commands, the inspector rail and Settings, Appearance.
