// The theme and glyph set the user chose, kept in `localStorage`. The chosen
// theme is stored whole, so a theme supplied through Nix applies before the
// first paint and is replaced by its current version once `themes.json` loads.
import {
  applyTheme,
  BUILTIN_THEMES,
  defaultTheme,
  GLYPH_SET_NAMES,
  GLYPH_SETS,
  type GlyphSet,
  type GlyphSetName,
  isGlyphSetName,
  joinThemes,
  parseTheme,
  parseThemes,
  type Theme,
} from "@angelia/ui";
import { useSyncExternalStore } from "react";

const THEME_KEY = "angelia.theme";
const GLYPHS_KEY = "angelia.glyphs";

export interface Appearance {
  themes: readonly Theme[];
  theme: Theme;
  glyphs: GlyphSetName;
}

function stored<T>(key: string, parse: (value: unknown) => T): T | undefined {
  try {
    const text = localStorage.getItem(key);
    return text === null ? undefined : parse(JSON.parse(text));
  } catch {
    return undefined;
  }
}

function systemScheme(): "dark" | "light" {
  return window.matchMedia("(prefers-color-scheme: light)").matches
    ? "light"
    : "dark";
}

let state: Appearance = {
  themes: BUILTIN_THEMES,
  theme: stored(THEME_KEY, parseTheme) ?? defaultTheme(systemScheme()),
  glyphs:
    stored(GLYPHS_KEY, (value) =>
      isGlyphSetName(value) ? value : undefined,
    ) ?? "unicode",
};
const listeners = new Set<() => void>();

function update(next: Partial<Appearance>): void {
  state = { ...state, ...next };
  applyTheme(document.documentElement, state.theme);
  listeners.forEach((listener) => listener());
}

/** Applies the stored theme and loads the themes the deployment supplies. */
export async function initAppearance(): Promise<void> {
  update({});
  let supplied: Theme[] = [];
  try {
    const answer = await fetch("/themes.json");
    // Without Nix themes the file is missing, and a dev server may answer
    // with its HTML page instead.
    if (
      answer.ok &&
      answer.headers.get("content-type")?.includes("json") === true
    )
      supplied = parseThemes(await answer.json());
  } catch (error) {
    console.warn("themes.json was not loaded:", error);
  }
  const themes = joinThemes(supplied);
  const current = themes.find((theme) => theme.id === state.theme.id);
  update({ themes, theme: current ?? defaultTheme(state.theme.scheme) });
  if (localStorage.getItem(THEME_KEY) === null) return;
  if (current === undefined) localStorage.removeItem(THEME_KEY);
  else localStorage.setItem(THEME_KEY, JSON.stringify(current));
}

export function setTheme(id: string): void {
  const theme = state.themes.find((candidate) => candidate.id === id);
  if (theme === undefined) return;
  localStorage.setItem(THEME_KEY, JSON.stringify(theme));
  update({ theme });
}

export function nextTheme(): void {
  const index = state.themes.findIndex((theme) => theme.id === state.theme.id);
  setTheme(state.themes[(index + 1) % state.themes.length].id);
}

export function setGlyphs(glyphs: GlyphSetName): void {
  localStorage.setItem(GLYPHS_KEY, JSON.stringify(glyphs));
  update({ glyphs });
}

export function nextGlyphs(): void {
  const index = GLYPH_SET_NAMES.indexOf(state.glyphs);
  setGlyphs(GLYPH_SET_NAMES[(index + 1) % GLYPH_SET_NAMES.length]);
}

export function useAppearance(): Appearance {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => state,
  );
}

export function useGlyphs(): GlyphSet {
  return GLYPH_SETS[useAppearance().glyphs];
}
