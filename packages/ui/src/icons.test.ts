import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { ICON_NAMES, ICONS } from "./icons.ts";

describe("ICONS", () => {
  test("holds the 34 icons of the sprite in its order", () => {
    assert.deepEqual(ICON_NAMES, [
      ...["check", "x", "plus", "chev", "down", "up", "alert", "dot", "run"],
      ...["branch", "file", "chat", "board", "repo", "shield", "list", "env"],
      ...["pencil", "info", "keys", "eye", "lock", "search", "todo", "send"],
      ...["term", "globe", "reload", "clip", "mic", "think", "bot"],
      ...["sliders", "at"],
    ]);
  });

  test("draws every icon with paths, circles and rectangles only", () => {
    for (const name of ICON_NAMES) {
      assert.ok(ICONS[name].length > 0, `${name} draws nothing`);
      for (const [tag] of ICONS[name])
        assert.ok(["path", "circle", "rect"].includes(tag), `${name}: ${tag}`);
    }
  });
});
