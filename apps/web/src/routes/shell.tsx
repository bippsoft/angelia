import {
  ConnectionClosedError,
  type ConnectionState,
  describeClose,
  describeUnsupportedVersion,
  UnsupportedVersionError,
} from "@angelia/client";
import { useCommands } from "@angelia/ui";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  type ErrorComponentProps,
  Outlet,
  useNavigate,
  useRouter,
} from "@tanstack/react-router";
import { useEffect, useState } from "react";

import { useGlyphs } from "../appearance.ts";
import { registry } from "../commands.ts";
import {
  api,
  client,
  dismissProblem,
  sessionKey,
  useConnectionState,
  useProblems,
  useSession,
} from "../connection.ts";
import { describeApiError } from "../messages.ts";
import { resetTasks } from "../tasks.ts";
import { Sidebar } from "./sidebar.tsx";

/** The layout around every screen that needs a session. */
export function Shell() {
  const session = useSession();
  const state = useConnectionState();
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  const logout = useMutation({
    mutationFn: async () => {
      // Stopping first means the 4002 close that follows is not read as a
      // logout from elsewhere.
      client.stop();
      await api.logout();
    },
    onSuccess: async () => {
      queryClient.removeQueries({ queryKey: sessionKey });
      resetTasks();
      await navigate({ to: "/login" });
    },
    onError: () => {
      if (session !== undefined) client.start(session.tenant);
    },
  });

  // Re-render once the palette command registers, for the shortcut shown.
  useCommands(registry);
  const { mutate: logOut, isPending: loggingOut } = logout;
  useEffect(
    () =>
      registry.register([
        {
          id: "session.logout",
          title: "Log out",
          group: "Session",
          shortcut: "Alt+Shift+Q",
          enabled: () => !loggingOut,
          run: () => logOut(),
        },
        {
          id: "connection.retry",
          title: "Reconnect now",
          group: "Session",
          shortcut: "Alt+R",
          enabled: () => client.state.status === "waiting",
          run: () => client.retryNow(),
        },
      ]),
    [logOut, loggingOut],
  );

  // A final close that logging in again does not fix replaces the screen.
  const blocked =
    state.status === "closed" &&
    ["unsupported_version", "refused", "transport"].includes(state.reason.kind)
      ? describeClose(state.reason)
      : undefined;

  return (
    <div className="shell">
      <header className="shell-header">
        <span className="brand">angelia</span>
        <ConnectionStatus state={state} />
        <span className="spacer" />
        {session !== undefined && (
          <span className="user" title={`user ${session.user_id}`}>
            {session.display_name ?? session.username}
          </span>
        )}
        <button
          type="button"
          className="link"
          aria-keyshortcuts={registry.ariaKeys("palette.open")}
          onClick={() => registry.run("palette.open")}
        >
          Commands <kbd>{registry.keys("palette.open")}</kbd>
        </button>
        <button
          type="button"
          aria-keyshortcuts={registry.ariaKeys("session.logout")}
          onClick={() => logout.mutate()}
          disabled={logout.isPending}
        >
          Log out
        </button>
      </header>
      {logout.isError && (
        <p role="alert" className="error banner">
          Logging out failed. {describeApiError(logout.error)}
        </p>
      )}
      <Problems />
      {blocked === undefined ? (
        <div className="shell-body">
          <Sidebar />
          <main className="shell-main">
            <Outlet />
          </main>
        </div>
      ) : (
        <main className="shell-main">
          <p role="alert" className="error">
            {blocked}
          </p>
        </main>
      )}
    </div>
  );
}

function ConnectionStatus({ state }: { state: ConnectionState }) {
  const glyphs = useGlyphs();
  const [now, setNow] = useState(() => Date.now());
  const waiting = state.status === "waiting";

  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(timer);
  }, [waiting]);

  let label: string;
  switch (state.status) {
    case "idle":
      label = "Not connected";
      break;
    case "connecting":
      label = state.attempt === 0 ? "Connecting" : "Reconnecting";
      break;
    case "open":
      label = "Connected";
      break;
    case "waiting":
      label = `Reconnecting in ${Math.max(0, Math.ceil((state.retryAt - now) / 1000))} s`;
      break;
    case "closed":
      label = "Disconnected";
      break;
  }

  return (
    <span className="connection" data-state={state.status}>
      <span className="glyph" aria-hidden="true">
        {state.status === "open"
          ? glyphs.connected
          : state.status === "closed" || state.status === "idle"
            ? glyphs.disconnected
            : glyphs.connecting}
      </span>
      <span role="status" aria-label="Connection">
        {label}
      </span>
      {waiting && (
        <button
          type="button"
          className="link"
          aria-keyshortcuts={registry.ariaKeys("connection.retry")}
          onClick={() => client.retryNow()}
        >
          Retry now
        </button>
      )}
    </span>
  );
}

function Problems() {
  const problems = useProblems();
  if (problems.length === 0) return null;
  return (
    <ul className="problems" aria-label="Protocol errors">
      {problems.map((problem) => (
        <li key={problem.id} role="alert" className="error banner">
          {problem.message}
          {problem.error !== undefined && ` (code ${problem.error.code})`}
          <button
            type="button"
            className="link"
            onClick={() => dismissProblem(problem.id)}
          >
            Dismiss
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Shown when the shell cannot get a session for a reason other than login. */
export function ShellError({ error }: ErrorComponentProps) {
  const router = useRouter();
  const queryClient = useQueryClient();
  let message = error instanceof Error ? error.message : String(error);
  if (error instanceof UnsupportedVersionError)
    message = describeUnsupportedVersion(error.versions);
  else if (error instanceof ConnectionClosedError)
    message = describeClose(error.reason);

  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <p role="alert" className="error">
        {message}
      </p>
      <button
        type="button"
        onClick={() => {
          queryClient.removeQueries({ queryKey: sessionKey });
          void router.invalidate();
        }}
      >
        Try again
      </button>
    </main>
  );
}
