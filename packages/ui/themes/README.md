# Built-in themes

Each JSON file here is one built-in theme in the token format of ADR 0048. Issue #121 compared each third-party palette with its upstream source on 2026-12-27. This file records the source, the commit compared, the license and every value that departs from upstream. `licenses/` holds the license text of each source, and the web build copies those files to `licenses/palettes/`. `src/builtin-themes.test.ts` checks every theme against the contrast and layering rules of ADR 0059 and the diff fills of ADR 0084.

Only color values are taken from each source, and no upstream code or comments. A token named `derived` below has no upstream counterpart. Its value comes from the design export in `docs/design/tokens/palettes.json` unless the entry says otherwise. Tints such as `selection`, `added`, `removed` and `warning_tint` are usually derived, since most upstream palettes define no opaque fill for them.

A value raised for contrast keeps the upstream hue and moves toward white on a dark theme or toward black on a light theme until it reaches 4.5 to 1. The ratio given beside an upstream value is the lowest it reaches against `background`, `layer_1`, `layer_2` and `selection`. A diff fill that holds text below 4.5 to 1 moves toward `layer_1` instead, so the text colors keep their values on every other surface.

## `oxocarbon-dark`

- **Source.** `lua/oxocarbon/init.lua` of https://github.com/nyoom-engineering/oxocarbon.nvim at `cd6523a0836d6e8ee823d343149fd06c7b71fdde`, dark palette.
- **License.** MIT, in `licenses/oxocarbon.txt`.
- **Upstream values.** `background` is `base00` `#161616`. `layer_1` to `layer_3` are `base01` to `base03`, which upstream computes as blends of `#161616` and `#ffffff` and which come to `#262626`, `#393939` and `#525252`. `border_0` is `base02` and `border_1` is `base03`. `foreground` is `base05`. `accent`, `accent_text` and `on_accent` are `base09` and `base00`. `success` is `base13`, `danger` is `base12` and `thinking` is `base14`.
- **Changed.** `foreground` moves from `#f2f4f8` to `#f2f2f2`, since upstream now blends neutral grays where earlier releases used cool grays. `danger` moves from `#f381b2`, which is not an upstream value, to `base12` `#ff7eb6`. Upstream colors errors with `base10` `#ee5396`, which reaches only 3.47 to 1. `muted` moves from the cool gray `#a2a9b0` to the neutral `#a2a2a2`, which is `base03` raised for contrast.
- **Derived.** `border_2` `#6f6f6f`, `selection`, `added`, `removed` and `warning_tint`. `warning` is `#f1c21b`, since Oxocarbon has no yellow.

## `oxocarbon-light`

- **Source.** The same file at the same commit, light palette.
- **License.** MIT, in `licenses/oxocarbon.txt`.
- **Upstream values.** `foreground` is `base04` `#37474f`. `accent` is `base11` `#0f62fe` with `#ffffff` on it. `border_0` and `border_1` are `base02` `#d0d0d0`.
- **Changed.** Upstream draws on `#ffffff` with `base01` `#f2f2f2` as the raised shade. The theme keeps the design's arrangement of a gray page under white cards, with `background` and `layer_2` at `base01` and `layer_1` and `layer_3` at `#ffffff`. The page moves from `#f2f4f8` to `#f2f2f2`. `foreground` moves from `#161616` to `base04`. `muted` moves from `#525f70` to `#5a666d`, which is `base05` `#90a4ae` raised for contrast. `border_0` to `border_2` move from the cool grays `#dde1e6`, `#bec6cf` and `#a1acba` to `#d0d0d0`, `#d0d0d0` and `#b1b1b1`. The last is the upstream blend of `#161616` and `#ffffff` at 0.7.
- **Raised by the design and kept.** `accent_text` `#0d56e0` from `base11`, which reaches 3.81 to 1. `success` `#266e3b` from `base13` `#42be65`, `warning` `#a34700` from `base10` `#ff6f00`, `danger` `#a73a69` from `base09` `#ee5396` and `thinking` `#6e5694` from `base14` `#be95ff`. Those four upstream colors reach 1.82, 2.13, 2.54 and 1.79 to 1.
- **Derived.** `selection`, `added`, `removed` and `warning_tint`.

## `nord`

- **Source.** `src/nord.css` of https://github.com/nordtheme/nord at `v0.2.0`, commit `1cef71605416a222e57225b544540ce0fcec18d4`.
- **License.** MIT, in `licenses/nord.txt`.
- **Upstream values.** `background` to `layer_3` are `nord0` to `nord3`. `border_0` is `nord1` and `border_1` is `nord3`. `accent` is `nord8` with `nord0` on it, and `warning` is `nord13`.
- **Changed.** `foreground` moves from `nord6` `#eceff4` to `nord4` `#d8dee9`, which Nord names its main text color. `selection` moves from `#44516b` to `nord2` `#434c5e`, which Nord names a selection color. Muted text reached only 4.35 to 1 on the old value.
- **Raised by the design and kept.** `accent_text` `#a1cdda` from `nord8`, which reaches 4.31 to 1. `success` `#b6cca4` from `nord14` `#a3be8c` at 4.23. `danger` `#e3bbbf` from `nord11` `#bf616a` at 2.11. `thinking` `#d6c1d2` from `nord15` `#b48ead` at 3.05.
- **Derived.** `border_2` `#616e88`, `muted` `#b8c0ce`, `added`, `removed` and `warning_tint`.

## `catppuccin-mocha`

- **Source.** `palette.json` of https://github.com/catppuccin/palette at `v1.8.0`, commit `07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd`, Mocha flavor.
- **License.** MIT, in `licenses/catppuccin.txt`.
- **Upstream values.** `background` is `crust`, `layer_1` is `base`, `layer_2` is `surface0` and `layer_3` is `surface1`. Catppuccin draws on `base`, and the theme puts the page on `crust` so that each layer gets lighter. `border_0` to `border_2` are `surface0` to `surface2`. `foreground` is `text` and `muted` is `subtext0`. `accent` and `accent_text` are `blue` with `crust` on the fill. `success`, `warning`, `danger` and `thinking` are `green`, `yellow`, `red` and `mauve`.
- **Changed.** Nothing.
- **Derived.** `selection`, `added`, `removed` and `warning_tint`.

## `gruvbox-dark`

- **Source.** `colors/gruvbox.vim` of https://github.com/morhetz/gruvbox at `v2.0.0`, commit `ef8864bb42bf244f0295d1c5a403b27e3d139695`, dark background with hard contrast.
- **License.** MIT, which the repository declares in `package.json` with Pavel Pertsev as author. The repository has no license file, so `licenses/gruvbox.txt` is the MIT text with that author's name.
- **Upstream values.** `background` is `dark0_hard`, `layer_1` is `dark0`, `layer_2` is `dark1` and `layer_3` is `dark2`. `border_0` to `border_2` are `dark1` to `dark3`. `foreground` is `light1`. `accent` is `bright_blue` with `dark0_hard` on it. `success` and `warning` are `bright_green` and `bright_yellow`.
- **Changed.** Nothing.
- **Raised by the design and kept.** `muted` `#b0a28f` from `light4` `#a89984`, which reaches 4.13 to 1. `accent_text` `#8eada1` from `bright_blue` at 4.27. `danger` `#fc8071` from `bright_red` `#fb4934` at 3.34. `thinking` `#d791a4` from `bright_purple` `#d3869b` at 4.19.
- **Derived.** `selection`, `added`, `removed` and `warning_tint`.

## `tokyo-night`

- **Source.** `lua/tokyonight/colors/storm.lua`, `night.lua` and `init.lua` of https://github.com/folke/tokyonight.nvim at `v4.14.1`, commit `590951094a8f0b422b17c45788500fd719de86aa`, night style.
- **License.** Apache-2.0, in `licenses/tokyonight.txt`. The repository has no `NOTICE` file.
- **Upstream values.** `background` is `bg_dark` `#16161e` and `layer_1` is `bg` `#1a1b26`. `layer_2` is `bg_highlight` and `layer_3` is `terminal_black`. `border_0` is `bg_highlight`, `border_1` is `fg_gutter` and `border_2` is `dark3`. `foreground` is `fg` and `muted` is `fg_dark`. `accent` and `accent_text` are `blue` with `bg_dark` on the fill. `success`, `warning`, `danger` and `thinking` are `green`, `yellow`, `red` and `magenta`. `selection` is `bg_visual`, which upstream computes as `blue0` at 40 percent over `bg`, giving `#283457`.
- **Changed.** `layer_1` moves from `#1f2335`, the storm style's `bg_dark`, to the night style's `bg`. `muted` moves from `#9aa5ce`, which the palette does not hold, to `fg_dark` `#a9b1d6`. `added` and `removed` move from `#20303b` and `#37222c` to the upstream diff fills, `green2` and `red1` at 25 percent over `bg`, which give `#243e4a` and `#4a272f`. Issue #177 lowered `added` to `green2` at 22 percent, which gives `#233a45`. At 25 percent `accent_text` reaches only 4.48 and `danger` 4.26 to 1 on it, and at 22 percent they reach 4.73 and 4.50.
- **Derived.** `warning_tint`.

## `github-dark`

- **Source.** The token files in `src/tokens/base/color/dark/` and `src/tokens/functional/color/` of https://github.com/primer/primitives at `@primer/primitives@11.10.1`, commit `4f2d11ba644b004bd463d0f0db61ce404d13d91c`, dark mode.
- **License.** MIT, in `licenses/primer.txt`.
- **Upstream values.** `background` is `bgColor.default`, `layer_1` is `bgColor.muted`, `layer_2` is `control.bgColor.rest` and `layer_3` is `control.bgColor.active`. `border_0`, `border_1` and `border_2` are `borderColor.muted`, `borderColor.default` and `borderColor.emphasis`. `foreground` and `muted` are `fgColor.default` and `fgColor.muted`. `accent` is `bgColor.accent.emphasis` with `fgColor.onEmphasis` on it, and `accent_text` is `fgColor.accent`. `success`, `warning` and `thinking` are `fgColor.success`, `fgColor.attention` and `fgColor.done`. `added`, `removed` and `warning_tint` are `bgColor.success.muted`, `bgColor.danger.muted` and `bgColor.attention.muted` composited over `background`.
- **Changed.** The design used the Primer 7 scale, and every gray moves to Primer 11. `layer_1` to `layer_3` move from `#161b22`, `#21262d` and `#30363d` to `#151b23`, `#212830` and `#2a313c`. `border_0` to `border_2` move from `#21262d`, `#30363d` and `#484f58` to `#3d444d`, `#3d444d` and `#656c76`. `foreground` moves from `#e6edf3` to `#f0f6fc` and `muted` from `#8b949e` to `#9198a1`. `accent` moves from `#58a6ff` with `#0d1117` on it to `#1f6feb` with `#ffffff`, as Primer fills its accent. `accent_text` moves from `#58a6ff` to `#4493f8`, `thinking` from `#bc8cff` to `#ab7df8` and `warning_tint` from `#272115` to `#272215`.
- **Raised by the design and kept.** `danger` `#f96159` from `fgColor.danger` `#f85149`, which reaches 4.26 to 1.
- **Derived.** `selection` `#1c2b41`. Primer's muted accent fill, `bgColor.accent.muted`, over `background` comes to `#111d2e`, which barely shows on the page.

## `github-light`

- **Source.** The same files at the same commit, light mode.
- **License.** MIT, in `licenses/primer.txt`.
- **Upstream values.** `background` and `layer_2` are `bgColor.default` and `layer_1` and `layer_3` are `bgColor.muted`. `border_0` and `border_1` are `borderColor.default` and `border_2` is `borderColor.emphasis`. `foreground` and `muted` are `fgColor.default` and `fgColor.muted`. `accent` and `accent_text` are `fgColor.accent` with `fgColor.onEmphasis` on the fill. `selection` is `bgColor.accent.muted` and `danger` is `fgColor.danger`. `added`, `removed` and `warning_tint` are `bgColor.success.muted`, `bgColor.danger.muted` and `bgColor.attention.muted`.
- **Changed.** `border_0` and `border_1` move from `#d0d7de` to `#d1d9e0` and `border_2` from `#afb8c1` to `#818b98`. `muted` moves from `#656d76` to `#59636e`. `accent_text` moves from `#0966d3` to `#0969da`, which reaches 4.56 to 1 on `selection`. `danger` moves from `#cf222e` to `#d1242f`.
- **Raised by the design and kept.** `success` `#197b35` from `fgColor.success` `#1a7f37` at 4.46 to 1, `warning` `#916100` from `fgColor.attention` `#9a6700` at 4.28 and `thinking` `#7e4ed8` from `fgColor.done` `#8250df` at 4.43.

## `clay-dark`

- **Source.** None. The design export defines the palette, which carries no third-party name.
- **Changed.** Nothing.

## `clay-light`

- **Source.** None, as for `clay-dark`.
- **Changed.** `layer_2` moves from `#f0eee6` to `#faf9f5`, the value of `background`, so that the layers alternate between two values as ADR 0059 requires. Issue #177 moved `removed` from `#ebcece` 10 percent toward `layer_1`, to `#edd3d3`. On the old value `muted`, `accent_text`, `success`, `warning` and `danger` reach between 4.33 and 4.47 to 1, and on the new one the lowest, `success`, reaches 4.51.

## `angelia-dark`

- **Source.** None. The values are the design export's.
- **Changed.** Nothing.

## `angelia-light`

- **Source.** None. The values are the design export's.
- **Changed.** Nothing.
