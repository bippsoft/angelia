// The themes every build carries. Nix can add more through `themes.json`.
import dark from "../themes/angelia-dark.json" with { type: "json" };
import light from "../themes/angelia-light.json" with { type: "json" };

import { parseTheme, type Theme } from "./theme.ts";

export const BUILTIN_THEMES: readonly Theme[] = [
  parseTheme(dark),
  parseTheme(light),
];

/** The built-in theme for a color scheme. */
export function defaultTheme(scheme: "dark" | "light"): Theme {
  return BUILTIN_THEMES.find((theme) => theme.scheme === scheme)!;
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
