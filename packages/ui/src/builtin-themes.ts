// The themes every build carries. Nix can add more through `themes.json`.
// `themes/README.md` records the upstream source and license of each palette.
import angeliaDark from "../themes/angelia-dark.json" with { type: "json" };
import angeliaLight from "../themes/angelia-light.json" with { type: "json" };
import catppuccinMocha from "../themes/catppuccin-mocha.json" with { type: "json" };
import clayDark from "../themes/clay-dark.json" with { type: "json" };
import clayLight from "../themes/clay-light.json" with { type: "json" };
import githubDark from "../themes/github-dark.json" with { type: "json" };
import githubLight from "../themes/github-light.json" with { type: "json" };
import gruvboxDark from "../themes/gruvbox-dark.json" with { type: "json" };
import nord from "../themes/nord.json" with { type: "json" };
import oxocarbonDark from "../themes/oxocarbon-dark.json" with { type: "json" };
import oxocarbonLight from "../themes/oxocarbon-light.json" with { type: "json" };
import tokyoNight from "../themes/tokyo-night.json" with { type: "json" };

import { parseTheme, type Theme } from "./theme.ts";

/** The built-in themes in the order `theme.next` steps through them. */
export const BUILTIN_THEMES: readonly Theme[] = [
  oxocarbonDark,
  oxocarbonLight,
  nord,
  catppuccinMocha,
  gruvboxDark,
  tokyoNight,
  githubDark,
  githubLight,
  clayDark,
  clayLight,
  angeliaDark,
  angeliaLight,
].map(parseTheme);

/**
 * The theme a device applies for its color scheme when the user has chosen
 * none. Issue #121 chose the Oxocarbon pair for now, under ADR 0059.
 */
export const DEFAULT_THEMES = {
  dark: "oxocarbon-dark",
  light: "oxocarbon-light",
} as const;

/** The default built-in theme for a color scheme. */
export function defaultTheme(scheme: "dark" | "light"): Theme {
  return BUILTIN_THEMES.find((theme) => theme.id === DEFAULT_THEMES[scheme])!;
}

/**
 * Joins the built-in themes with themes supplied at deploy time. A supplied
 * theme that reuses a built-in id is dropped, so the built-ins stay as shipped.
 */
export function joinThemes(supplied: readonly Theme[]): Theme[] {
  const builtin = new Set(BUILTIN_THEMES.map((theme) => theme.id));
  return [
    ...BUILTIN_THEMES,
    ...supplied.filter((theme) => !builtin.has(theme.id)),
  ];
}
