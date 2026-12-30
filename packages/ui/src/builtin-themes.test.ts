// The built-in palettes against the rules of ADR 0059.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";

import {
  BUILTIN_THEMES,
  DEFAULT_THEMES,
  defaultTheme,
} from "./builtin-themes.ts";
import type { ColorToken } from "./theme.ts";

// Relative luminance and contrast ratio as WCAG 2.2 defines them.
function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((start) => {
    const channel = parseInt(hex.slice(start, start + 2), 16) / 255;
    return channel <= 0.04045
      ? channel / 12.92
      : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

// Text sits on the background, every layer and a selected row. The shell
// never sets muted text on `layer_3`, whose chips and keys use the text color.
const SURFACES: Record<"foreground" | "muted", readonly ColorToken[]> = {
  foreground: ["background", "layer_1", "layer_2", "layer_3", "selection"],
  muted: ["background", "layer_1", "layer_2", "selection"],
};

// A diff of ADR 0084 sets text and highlighted tokens on its fills.
const DIFF_TEXT = [
  "foreground",
  "muted",
  "accent_text",
  "success",
  "warning",
  "danger",
] as const satisfies readonly ColorToken[];

const DIFF_FILLS = [
  "added",
  "removed",
] as const satisfies readonly ColorToken[];

const LAYERS = ["background", "layer_1", "layer_2", "layer_3"] as const;

describe("built-in themes", () => {
  test("ship the twelve palettes of ADR 0059 with unique ids", () => {
    const ids = BUILTIN_THEMES.map((theme) => theme.id);
    assert.equal(new Set(ids).size, 12);
    assert.deepEqual(ids.toSorted(), [
      "angelia-dark",
      "angelia-light",
      "catppuccin-mocha",
      "clay-dark",
      "clay-light",
      "github-dark",
      "github-light",
      "gruvbox-dark",
      "nord",
      "oxocarbon-dark",
      "oxocarbon-light",
      "tokyo-night",
    ]);
  });

  test("default to the Oxocarbon pair chosen in #121", () => {
    assert.deepEqual(DEFAULT_THEMES, {
      dark: "oxocarbon-dark",
      light: "oxocarbon-light",
    });
    assert.equal(defaultTheme("dark").scheme, "dark");
    assert.equal(defaultTheme("light").scheme, "light");
  });

  for (const theme of BUILTIN_THEMES) {
    describe(theme.id, () => {
      for (const [text, surfaces] of Object.entries(SURFACES))
        test(`${text} reaches 4.5 to 1 on every surface it sits on`, () => {
          for (const surface of surfaces) {
            const ratio = contrast(
              theme.colors[text as keyof typeof SURFACES],
              theme.colors[surface],
            );
            assert.ok(
              ratio >= 4.5,
              `${text} on ${surface} is ${ratio.toFixed(2)} to 1`,
            );
          }
        });

      for (const fill of DIFF_FILLS)
        test(`diff text reaches 4.5 to 1 on ${fill}`, () => {
          for (const text of DIFF_TEXT) {
            const ratio = contrast(theme.colors[text], theme.colors[fill]);
            assert.ok(
              ratio >= 4.5,
              `${text} on ${fill} is ${ratio.toFixed(2)} to 1`,
            );
          }
        });

      test("on_accent reaches 4.5 to 1 on the accent fill", () => {
        const ratio = contrast(theme.colors.on_accent, theme.colors.accent);
        assert.ok(ratio >= 4.5, `on_accent is ${ratio.toFixed(2)} to 1`);
      });

      const rule =
        theme.scheme === "dark"
          ? "layers get lighter from the background to layer_3"
          : "layers alternate between two values";
      test(rule, () => {
        const [background, one, two, three] = LAYERS.map(
          (layer) => theme.colors[layer],
        );
        if (theme.scheme === "dark") {
          const steps = [background, one, two, three].map(luminance);
          for (let i = 1; i < steps.length; i++)
            assert.ok(
              steps[i] > steps[i - 1],
              `${LAYERS[i]} is not lighter than ${LAYERS[i - 1]}`,
            );
        } else {
          assert.notEqual(one, background);
          assert.equal(two, background);
          assert.equal(three, one);
        }
      });
    });
  }

  test("each have a section in the README that records their source", () => {
    const readme = readFileSync(
      new URL("../themes/README.md", import.meta.url),
      "utf8",
    );
    for (const theme of BUILTIN_THEMES)
      assert.match(readme, new RegExp(`^## \`${theme.id}\`$`, "m"));
  });
});
