import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";

import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

// The SIL Open Font License asks every copy of the fonts to carry the
// copyright notice and the license, so the build writes each package's
// license file beside the font files under ADR 0064.
const FONTS = ["@fontsource/geist-mono", "@fontsource/ibm-plex-sans"];

// The built-in palettes take their colors from projects under MIT and
// Apache-2.0, whose notices travel with the build under ADR 0002.
const PALETTE_LICENSES = new URL(
  "../../packages/ui/themes/licenses/",
  import.meta.url,
);

function licenses(): Plugin {
  const require = createRequire(import.meta.url);
  return {
    name: "angelia-licenses",
    apply: "build",
    generateBundle() {
      for (const font of FONTS)
        this.emitFile({
          type: "asset",
          fileName: `licenses/${font.split("/")[1]}.txt`,
          source: readFileSync(require.resolve(`${font}/LICENSE`), "utf8"),
        });
      for (const file of readdirSync(PALETTE_LICENSES))
        this.emitFile({
          type: "asset",
          fileName: `licenses/palettes/${file}`,
          source: readFileSync(new URL(file, PALETTE_LICENSES), "utf8"),
        });
    },
  };
}

// The dev server forwards the API and the WebSocket to a coordinator, so the
// session cookie and the origin check see one origin as they do in production.
const coordinator =
  process.env.ANGELIA_COORDINATOR_URL ?? "http://127.0.0.1:8470";

export default defineConfig({
  plugins: [react(), licenses()],
  build: {
    // A font or image inlined as a `data:` URL would fail the coordinator's
    // `default-src 'self'`, so every asset stays a file.
    assetsInlineLimit: 0,
  },
  server: {
    proxy: {
      "/api": { target: coordinator, ws: true },
    },
  },
});
