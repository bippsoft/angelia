import { CommandPalette, GLYPH_SET_NAMES, ShortcutHelp } from "@angelia/ui";
import { useQueryClient } from "@tanstack/react-query";
import {
  type ErrorComponentProps,
  Link,
  Outlet,
  useRouter,
} from "@tanstack/react-router";
import { useEffect, useState } from "react";

import {
  nextGlyphs,
  nextTheme,
  setGlyphs,
  setTheme,
  useAppearance,
} from "../appearance.ts";
import { registry } from "../commands.ts";
import { client, sessionKey } from "../connection.ts";

/** Sends the user to the login screen when the session ends under them. */
export function Root() {
  const router = useRouter();
  const queryClient = useQueryClient();

  useEffect(
    () =>
      client.onState((state) => {
        if (state.status !== "closed") return;
        const { kind } = state.reason;
        if (
          kind !== "session_expired" &&
          kind !== "logged_out" &&
          kind !== "unauthenticated"
        )
          return;
        // Without a session the shell's own check sends the user to login.
        if (queryClient.getQueryData(sessionKey) === undefined) return;
        queryClient.removeQueries({ queryKey: sessionKey });
        void router.navigate({
          to: "/login",
          search: { redirect: router.state.location.href, reason: kind },
        });
      }),
    [router, queryClient],
  );

  return (
    <>
      <Outlet />
      <GlobalCommands />
    </>
  );
}

/** The commands every screen offers, with the palette and the shortcut list. */
function GlobalCommands() {
  const [palette, setPalette] = useState(false);
  const [help, setHelp] = useState(false);
  const { themes } = useAppearance();

  useEffect(
    () =>
      registry.register([
        {
          id: "palette.open",
          title: "Open the command palette",
          group: "General",
          shortcut: "Mod+K",
          run: () => {
            setHelp(false);
            setPalette((open) => !open);
          },
        },
        {
          id: "help.shortcuts",
          title: "Show keyboard shortcuts",
          group: "General",
          shortcut: "?",
          run: () => {
            setPalette(false);
            setHelp((open) => !open);
          },
        },
        {
          id: "theme.next",
          title: "Next theme",
          group: "Appearance",
          shortcut: "Alt+T",
          run: nextTheme,
        },
        {
          id: "glyphs.next",
          title: "Next glyph set",
          group: "Appearance",
          shortcut: "Alt+G",
          run: nextGlyphs,
        },
        ...GLYPH_SET_NAMES.map((name) => ({
          id: `glyphs.use.${name}`,
          title: `Glyphs: ${name}`,
          group: "Appearance",
          run: () => setGlyphs(name),
        })),
      ]),
    [],
  );

  useEffect(
    () =>
      registry.register(
        themes.map((theme) => ({
          id: `theme.use.${theme.id}`,
          title: `Theme: ${theme.name}`,
          group: "Appearance",
          run: () => setTheme(theme.id),
        })),
      ),
    [themes],
  );

  return (
    <>
      <CommandPalette
        registry={registry}
        open={palette}
        onClose={() => setPalette(false)}
      />
      <ShortcutHelp
        registry={registry}
        open={help}
        onClose={() => setHelp(false)}
      />
    </>
  );
}

export function RootError({ error }: ErrorComponentProps) {
  const router = useRouter();
  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <p role="alert" className="error">
        {error instanceof Error ? error.message : String(error)}
      </p>
      <button type="button" onClick={() => void router.invalidate()}>
        Try again
      </button>
    </main>
  );
}

export function NotFound() {
  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <p>Nothing lives at this address.</p>
      <Link to="/">Go to the start</Link>
    </main>
  );
}
