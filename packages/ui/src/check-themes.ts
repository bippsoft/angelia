// Checks a `themes.json` before Nix adds it to the web build, so a theme
// that the web client would refuse fails the build instead.
//
//     node check-themes.ts themes.json
import { readFileSync } from "node:fs";

import { BUILTIN_THEMES } from "./builtin-themes.ts";
import { parseThemes } from "./theme.ts";

const [path] = process.argv.slice(2);
if (path === undefined) {
  console.error("usage: node check-themes.ts themes.json");
  process.exit(2);
}

try {
  const themes = parseThemes(JSON.parse(readFileSync(path, "utf8")));
  for (const { id } of themes)
    if (BUILTIN_THEMES.some((theme) => theme.id === id))
      throw new Error(`theme \`${id}\` reuses the id of a built-in theme`);
  console.log(
    `${path} holds ${themes.length} valid ${themes.length === 1 ? "theme" : "themes"}`,
  );
} catch (error) {
  console.error(
    `${path}: ${error instanceof Error ? error.message : String(error)}`,
  );
  process.exit(1);
}
