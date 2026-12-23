import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// The dev server forwards the API and the WebSocket to a coordinator, so the
// session cookie and the origin check see one origin as they do in production.
const coordinator =
  process.env.ANGELIA_COORDINATOR_URL ?? "http://127.0.0.1:8470";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/api": { target: coordinator, ws: true },
    },
  },
});
