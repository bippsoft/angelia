// The token themes of ADR 0048 in the format of ADR 0059. A theme is JSON
// with a fixed set of color and font tokens, so the same file loads in the
// browser, in the desktop app and in the Nix build that checks themes before
// they ship.

/**
 * Every color token a theme sets, each a CSS custom property `--color-<name>`.
 * A nested surface takes the next layer up, and a border takes the token of
 * the layer the element sits on.
 */
export const COLOR_TOKENS = [
  "background",
  "layer_1",
  "layer_2",
  "layer_3",
  "border_0",
  "border_1",
  "border_2",
  "foreground",
  "muted",
  "accent",
  "on_accent",
  "accent_text",
  "selection",
  "success",
  "warning",
  "danger",
  "added",
  "removed",
  "thinking",
  "warning_tint",
] as const;

export type ColorToken = (typeof COLOR_TOKENS)[number];

export interface Theme {
  /** Lowercase letters, digits and hyphens, unique among loaded themes. */
  id: string;
  /** The name the palette and the help screen show. */
  name: string;
  /** Sets `color-scheme`, so form controls and scrollbars match. */
  scheme: "dark" | "light";
  colors: Record<ColorToken, string>;
  font: {
    /** A CSS font-family list for the interface. */
    interface: string;
    /** A CSS font-family list for code, diffs, paths and terminal text. */
    code: string;
    /** Pixels, from 10 to 32. */
    size: number;
    /** A multiple of the font size, from 1 to 3. */
    line_height: number;
  };
}

export class ThemeError extends Error {
  override readonly name = "ThemeError";
}

const ID = /^[a-z0-9][a-z0-9-]{0,63}$/;
const HEX = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i;
// Characters that could end a declaration or a rule in a stylesheet.
const UNSAFE_FAMILY = /[;{}<>\\\n\r]/;

function record(value: unknown, where: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    throw new ThemeError(`${where} must be an object`);
  return value as Record<string, unknown>;
}

function onlyKeys(
  value: Record<string, unknown>,
  keys: readonly string[],
  where: string,
): void {
  for (const key of Object.keys(value))
    if (!keys.includes(key))
      throw new ThemeError(`${where} has an unknown key \`${key}\``);
}

function text(value: unknown, where: string): string {
  if (typeof value !== "string" || value.trim() === "")
    throw new ThemeError(`${where} must be a non-empty string`);
  return value;
}

function number(value: unknown, min: number, max: number, where: string) {
  if (typeof value !== "number" || !(value >= min && value <= max))
    throw new ThemeError(`${where} must be a number from ${min} to ${max}`);
  return value;
}

function family(value: unknown, where: string): string {
  const list = text(value, where);
  if (UNSAFE_FAMILY.test(list) || list.length > 300)
    throw new ThemeError(`${where} must be a CSS font-family list`);
  return list;
}

/**
 * Checks a parsed JSON value against the token set and returns it as a theme.
 * Unknown keys are refused, so a misspelled token fails instead of vanishing.
 */
export function parseTheme(value: unknown): Theme {
  const theme = record(value, "a theme");
  onlyKeys(theme, ["id", "name", "scheme", "colors", "font"], "a theme");
  const id = text(theme.id, "`id`");
  if (!ID.test(id))
    throw new ThemeError(
      `\`id\` \`${id}\` must be lowercase letters, digits and hyphens`,
    );
  const where = `theme \`${id}\``;
  const name = text(theme.name, `${where} \`name\``);
  if (theme.scheme !== "dark" && theme.scheme !== "light")
    throw new ThemeError(`${where} \`scheme\` must be "dark" or "light"`);

  const colors = record(theme.colors, `${where} \`colors\``);
  onlyKeys(colors, COLOR_TOKENS, `${where} \`colors\``);
  const parsed = {} as Record<ColorToken, string>;
  for (const token of COLOR_TOKENS) {
    const color = colors[token];
    if (typeof color !== "string" || !HEX.test(color))
      throw new ThemeError(
        `${where} color \`${token}\` must be a hex color such as #1a2b3c`,
      );
    parsed[token] = color;
  }

  const font = record(theme.font, `${where} \`font\``);
  onlyKeys(
    font,
    ["interface", "code", "size", "line_height"],
    `${where} \`font\``,
  );

  return {
    id,
    name,
    scheme: theme.scheme,
    colors: parsed,
    font: {
      interface: family(font.interface, `${where} \`font.interface\``),
      code: family(font.code, `${where} \`font.code\``),
      size: number(font.size, 10, 32, `${where} \`font.size\``),
      line_height: number(
        font.line_height,
        1,
        3,
        `${where} \`font.line_height\``,
      ),
    },
  };
}

/** Parses a list of themes and refuses an id that appears twice. */
export function parseThemes(value: unknown): Theme[] {
  if (!Array.isArray(value))
    throw new ThemeError("a theme list must be an array");
  const themes = value.map(parseTheme);
  const seen = new Set<string>();
  for (const { id } of themes) {
    if (seen.has(id)) throw new ThemeError(`theme \`${id}\` appears twice`);
    seen.add(id);
  }
  return themes;
}

/** The CSS custom properties of a theme, keyed by property name. */
export function themeProperties(theme: Theme): Record<string, string> {
  const properties: Record<string, string> = {
    "color-scheme": theme.scheme,
    "--font-interface": theme.font.interface,
    "--font-code": theme.font.code,
    "--font-size": `${theme.font.size}px`,
    "--line-height": String(theme.font.line_height),
  };
  for (const token of COLOR_TOKENS)
    properties[`--color-${token}`] = theme.colors[token];
  return properties;
}

/** The part of an element `applyTheme` writes to. */
export interface ThemeTarget {
  style: { setProperty(name: string, value: string): void };
  dataset: Record<string, string | undefined>;
}

/**
 * Sets a theme's properties on an element's inline style. Inline styles set
 * from script pass the `default-src 'self'` policy the coordinator sends,
 * which a generated `<style>` element would not.
 */
export function applyTheme(target: ThemeTarget, theme: Theme): void {
  for (const [name, value] of Object.entries(themeProperties(theme)))
    target.style.setProperty(name, value);
  target.dataset.theme = theme.id;
}
