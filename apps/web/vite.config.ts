import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

// The SIL Open Font License asks every copy of the fonts to carry the
// copyright notice and the license, so the build writes each package's
// license file beside the font files under ADR 0064.
const FONTS = ["@fontsource/geist-mono", "@fontsource/ibm-plex-sans"];

function fontLicenses(): Plugin {
  const require = createRequire(import.meta.url);
  return {
    name: "angelia-font-licenses",
    apply: "build",
    generateBundle() {
      for (const font of FONTS)
        this.emitFile({
          type: "asset",
          fileName: `licenses/${font.split("/")[1]}.txt`,
          source: readFileSync(require.resolve(`${font}/LICENSE`), "utf8"),
        });
    },
  };
}

// The dev server forwards the API and the WebSocket to a coordinator, so the
// session cookie and the origin check see one origin as they do in production.
const coordinator =
  process.env.ANGELIA_COORDINATOR_URL ?? "http://127.0.0.1:8470";

export default defineConfig({
  plugins: [react(), fontLicenses()],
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
