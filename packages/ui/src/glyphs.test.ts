import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  type GlyphName,
  GLYPH_SET_NAMES,
  GLYPH_SETS,
  isGlyphSetName,
} from "./glyphs.ts";

const names = Object.keys(GLYPH_SETS.unicode).sort() as GlyphName[];

/** The glyphs of one set as name and glyph pairs. */
const entries = (set: keyof typeof GLYPH_SETS) =>
  names.map((name): [GlyphName, string] => [name, GLYPH_SETS[set][name]]);

describe("glyph sets", () => {
  test("cover unicode, nerd and ascii with the same glyph names", () => {
    assert.deepEqual([...GLYPH_SET_NAMES], ["unicode", "nerd", "ascii"]);
    for (const set of GLYPH_SET_NAMES)
      assert.deepEqual(Object.keys(GLYPH_SETS[set]).sort(), names, set);
  });

  test("give every glyph at least one character", () => {
    for (const set of GLYPH_SET_NAMES)
      for (const [name, glyph] of entries(set))
        assert.ok(glyph.length > 0, `${set}.${name}`);
  });

  test("keep ascii to printable ASCII", () => {
    for (const [name, glyph] of entries("ascii"))
      assert.match(glyph, /^[\x20-\x7e]+$/, name);
  });

  test("keep unicode out of the private use area, which only Nerd Fonts fill", () => {
    for (const [name, glyph] of entries("unicode"))
      assert.doesNotMatch(glyph, /[\ue000-\uf8ff]/, name);
  });

  test("draw nerd status glyphs from the private use area", () => {
    for (const name of ["pending", "running", "success", "failure"] as const)
      assert.match(GLYPH_SETS.nerd[name], /^[\ue000-\uf8ff]$/, name);
  });

  test("isGlyphSetName accepts only the three names", () => {
    assert.ok(isGlyphSetName("nerd"));
    assert.ok(!isGlyphSetName("emoji"));
    assert.ok(!isGlyphSetName(undefined));
  });
});
