import type { ConnectionState } from "@angelia/client";
import { useEffect, useState } from "react";

import { registry } from "../commands.ts";
import { client } from "../connection.ts";
import { useLayout } from "../layout.ts";

/**
 * The footer of the left column, with the connection to the coordinator, the
 * user and logging out. Details mode adds the column's key hints.
 */
export function SessionFooter({
  state,
  user,
  loggingOut,
  onLogOut,
  hint,
}: {
  state: ConnectionState;
  user: string | undefined;
  loggingOut: boolean;
  onLogOut: () => void;
  hint: string;
}) {
  const { details } = useLayout();
  return (
    <footer className="column-footer">
      <ConnectionStatus state={state} />
      <div className="footer-row">
        {user !== undefined && <span className="user">{user}</span>}
        <button
          type="button"
          className="link"
          aria-keyshortcuts={registry.ariaKeys("session.logout")}
          onClick={onLogOut}
          disabled={loggingOut}
        >
          Log out
        </button>
      </div>
      {details && <p className="hint">{hint}</p>}
    </footer>
  );
}

function ConnectionStatus({ state }: { state: ConnectionState }) {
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
      <span className="status-mark" aria-hidden="true" />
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
