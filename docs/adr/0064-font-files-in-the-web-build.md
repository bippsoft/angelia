# 0064. Font files in the web build

- Status: Accepted
- Date: 2026-12-26

## Context

[ADR 0059](0059-interface-design.md) makes IBM Plex Sans the interface face and Geist Mono the code face, and `docs/design/tokens/fonts.json` lists eight other pairings. The coordinator sends `default-src 'self'` with HTML, and the desktop app of [ADR 0053](0053-desktop-app.md) applies the same policy, so a font from another origin never loads and the font files have to ship in the web build.

Both faces are published under the SIL Open Font License 1.1. The allow list of [ADR 0002](0002-license-split.md) does not hold `OFL-1.1`, and the exceptions it names so far cover packages that never ship in the bundle. The Fontsource packages `@fontsource/ibm-plex-sans` and `@fontsource/geist-mono` carry the font files as one WOFF2 file per script subset and weight, with one CSS file per weight, and `pnpm licenses list` reports both as `OFL-1.1`. The JavaScript license check of `nix/licenses.nix` refuses them without an exception. The packages for the other pairings, which are Inter, JetBrains Mono, IBM Plex Mono, Fira Code, Source Code Pro and Atkinson Hyperlegible Mono, are `OFL-1.1` as well.

## Decision

**Packages.** `apps/web` depends on `@fontsource/ibm-plex-sans` and `@fontsource/geist-mono` at 6.0.0, and `apps/web/src/main.tsx` imports weights 400 and 700 of each. Every `@font-face` rule carries a `unicode-range`, so a browser fetches only the subsets that the page's text uses. The built-in themes name `IBM Plex Sans` and `Geist Mono` first in their `font.interface` and `font.code` lists.

**License.** OFL-1.1 lets the fonts be bundled and redistributed with software, provided they are not sold by themselves, each copy carries the copyright notice and the license, and a modified font drops its reserved font name. Angelia ships the files as the packages publish them. `nix/licenses.nix` admits `OFL-1.1` for these two packages through one named exception each, and ADR 0002 lists them. A Vite plugin in `apps/web/vite.config.ts` writes each package's `LICENSE` to `licenses/ibm-plex-sans.txt` and `licenses/geist-mono.txt` in the web build, so every copy of the fonts travels with its notice. No other package gains `OFL-1.1`.

**Assets.** `build.assetsInlineLimit` is 0, so Vite never turns a small font subset into a `data:` URL, which `default-src 'self'` would refuse.

**Other pairings.** The eight other pairings of `fonts.json` do not ship with this record. Each would add one package and one named exception, which the change that ships it proposes. A supplied theme may still name any of these faces, and a system that has the face installed renders it.

## Consequences

The web build grows by 28 WOFF2 files of about 296 KB. A page whose text is Latin fetches the Latin subsets of two weights of each face, which come to about 72 KB, and the browser caches them under their hashed names. The desktop app embeds the same build, so it shows the same faces offline.

The exception names packages and not the license, so a dependency that brings `OFL-1.1` code still fails the check. Fontsource subsets the fonts as Google Fonts serves them. A face that Fontsource does not publish needs its files vendored with their license, which a later record can take up.
