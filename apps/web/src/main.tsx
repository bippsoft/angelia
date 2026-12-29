// The default font pair of ADR 0059, served from the build under ADR 0064,
// since the coordinator's `default-src 'self'` refuses a font from elsewhere.
import "@fontsource/geist-mono/400.css";
import "@fontsource/geist-mono/700.css";
import "@fontsource/ibm-plex-sans/400.css";
import "@fontsource/ibm-plex-sans/700.css";
import { QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { initAppearance } from "./appearance.ts";
import { listenForApprovals } from "./approvals.ts";
import { listenForShortcuts } from "./commands.ts";
import { queryClient } from "./connection.ts";
import { router } from "./router.tsx";
import { listenForSigning } from "./signing.ts";
import "./styles.css";

const root = document.getElementById("root");
if (root === null) {
  throw new Error("index.html has no #root element");
}

void initAppearance();
listenForShortcuts();
listenForSigning();
listenForApprovals();

createRoot(root).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  </StrictMode>,
);
