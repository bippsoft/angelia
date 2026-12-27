import assert from "node:assert/strict";
import { describe, test } from "node:test";

import dark from "../themes/angelia-dark.json" with { type: "json" };
import { BUILTIN_THEMES, joinThemes } from "./builtin-themes.ts";
import {
  applyTheme,
  COLOR_TOKENS,
  parseTheme,
  parseThemes,
  themeProperties,
} from "./theme.ts";

const valid = () => structuredClone(dark) as Record<string, unknown>;

describe("parseTheme", () => {
  test("knows the twenty color tokens of ADR 0059", () => {
    assert.equal(COLOR_TOKENS.length, 20);
  });

  test("accepts the built-in themes, one dark and one light", () => {
    assert.deepEqual(
      BUILTIN_THEMES.map((theme) => [theme.id, theme.scheme]),
      [
        ["angelia-dark", "dark"],
        ["angelia-light", "light"],
      ],
    );
  });

  test("refuses a theme that misses a color token", () => {
    const theme = valid();
    delete (theme.colors as Record<string, unknown>).accent;
    assert.throws(
      () => parseTheme(theme),
      /color `accent` must be a hex color/,
    );
  });

  test("refuses an unknown token, so a misspelling does not vanish", () => {
    const theme = valid();
    (theme.colors as Record<string, unknown>).acent = "#ffffff";
    assert.throws(() => parseTheme(theme), /unknown key `acent`/);
  });

  test("refuses a color that is not hex", () => {
    const theme = valid();
    (theme.colors as Record<string, unknown>).background = "red; x: y";
    assert.throws(() => parseTheme(theme), /`background` must be a hex color/);
  });

  test("refuses a font family that could end the declaration", () => {
    const theme = valid();
    (theme.font as Record<string, unknown>).code = "mono; } body { x: y";
    assert.throws(
      () => parseTheme(theme),
      /`font.code` must be a CSS font-family list/,
    );
  });

  test("refuses the single font family of the thirteen-token format", () => {
    const theme = valid();
    const font = theme.font as Record<string, unknown>;
    delete font.interface;
    font.family = "monospace";
    assert.throws(() => parseTheme(theme), /unknown key `family`/);
  });

  test("refuses a theme that still sets `surface` and `border`", () => {
    const theme = valid();
    (theme.colors as Record<string, unknown>).surface = "#171a1d";
    assert.throws(() => parseTheme(theme), /unknown key `surface`/);
  });

  test("refuses a font size outside 10 to 32 pixels", () => {
    const theme = valid();
    (theme.font as Record<string, unknown>).size = 64;
    assert.throws(
      () => parseTheme(theme),
      /`font.size` must be a number from 10 to 32/,
    );
  });

  test("refuses an id with characters other than lowercase letters, digits and hyphens", () => {
    assert.throws(
      () => parseTheme({ ...valid(), id: "My Theme" }),
      /lowercase letters, digits and hyphens/,
    );
  });
});

describe("parseThemes", () => {
  test("refuses an id that appears twice", () => {
    assert.throws(
      () => parseThemes([valid(), valid()]),
      /theme `angelia-dark` appears twice/,
    );
  });

  test("refuses a value that is not a list", () => {
    assert.throws(() => parseThemes(valid()), /must be an array/);
  });
});

describe("joinThemes", () => {
  test("adds supplied themes after the built-ins and drops a reused built-in id", () => {
    const nord = parseTheme({ ...valid(), id: "nord", name: "Nord" });
    const fake = parseTheme({ ...valid(), name: "Not the built-in" });
    const joined = joinThemes([nord, fake]);
    assert.deepEqual(
      joined.map((theme) => theme.name),
      ["Angelia dark", "Angelia light", "Nord"],
    );
  });
});

describe("themeProperties", () => {
  test("sets one custom property per token and the color scheme", () => {
    const properties = themeProperties(BUILTIN_THEMES[0]);
    for (const token of COLOR_TOKENS)
      assert.match(properties[`--color-${token}`], /^#/);
    assert.equal(properties["color-scheme"], "dark");
    assert.equal(properties["--color-on_accent"], "#0f1215");
    assert.match(properties["--font-interface"], /IBM Plex Sans/);
    assert.match(properties["--font-code"], /Geist Mono/);
    assert.equal(properties["--font-size"], "13px");
    assert.equal(properties["--line-height"], "1.5");
  });

  test("applyTheme writes the properties and the theme id", () => {
    const set = new Map<string, string>();
    const target = {
      style: {
        setProperty: (name: string, value: string) => set.set(name, value),
      },
      dataset: {} as Record<string, string | undefined>,
    };
    applyTheme(target, BUILTIN_THEMES[1]);
    assert.equal(target.dataset.theme, "angelia-light");
    assert.equal(set.get("color-scheme"), "light");
    assert.equal(set.size, COLOR_TOKENS.length + 5);
  });
});
