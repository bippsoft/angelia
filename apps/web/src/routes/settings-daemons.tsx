// Settings, Daemons of ADR 0093. The owner mints a join token, sees it once
// with the command that enrolls a host with it, and lists and revokes the
// enrolled daemons. The section shows only while `GET /api/v1/daemons`
// answers, so a user without the owner's permission sees no entry for it.
import {
  ApiError,
  type DaemonInfo,
  daemonInvocation,
  daemonState,
  type JoinToken,
} from "@angelia/client";
import { Icon } from "@angelia/ui";
import {
  queryOptions,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { Link, Navigate } from "@tanstack/react-router";
import { useId, useState } from "react";

import { api } from "../connection.ts";
import { useLayout } from "../layout.ts";
import { describeApiError } from "../messages.ts";
import { platform } from "../platform.ts";

/** How often the open section lists the daemons again, for their connections. */
const LIST_INTERVAL_MS = 5_000;

const daemonsQuery = queryOptions({
  queryKey: ["daemons"],
  queryFn: () => api.daemons(),
});

/** Whether the coordinator refused the listing for want of the owner's permission. */
function forbidden(error: unknown): boolean {
  return error instanceof ApiError && error.status === 403;
}

function formatTime(seconds: number): string {
  return new Date(seconds * 1000).toLocaleString();
}

/** The entry of the settings list, shown once the coordinator lists daemons. */
export function DaemonsLink() {
  const daemons = useQuery(daemonsQuery);
  if (daemons.isPending || forbidden(daemons.error)) return null;
  return (
    <li>
      <Link
        to="/settings/daemons"
        className="task-row"
        activeProps={{ "aria-current": "page" }}
      >
        <Icon name="term" />
        <span className="task-text">
          <span className="task-name">Daemons</span>
        </span>
      </Link>
    </li>
  );
}

/** Copies `text`, and says so beside the button for a moment. */
function CopyButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="secondary"
      aria-label={label}
      onClick={() => {
        void navigator.clipboard?.writeText(text).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 2_000);
        });
      }}
    >
      <Icon name="clip" />
      {copied ? "Copied" : "Copy"}
    </button>
  );
}

/** A minted join token, the time it expires and the command that uses it. */
function Minted({ minted, onDone }: { minted: JoinToken; onDone: () => void }) {
  const [name, setName] = useState("");
  const nameId = useId();
  const invocation = daemonInvocation(
    minted.token,
    platform.coordinatorUrl,
    name,
  );
  return (
    <section className="join-token" aria-label="Join token">
      <p className="notice">
        This token is shown once. It enrolls one daemon and expires at{" "}
        <time dateTime={new Date(minted.expires_at * 1000).toISOString()}>
          {formatTime(minted.expires_at)}
        </time>
        .
      </p>
      <div className="join-token-value">
        <code aria-label="Token">{minted.token}</code>
        <CopyButton text={minted.token} label="Copy the join token" />
      </div>
      <label htmlFor={nameId} className="setting-name">
        Name of the host
      </label>
      <input
        id={nameId}
        value={name}
        placeholder="Optional, such as dev-01"
        onChange={(event) => setName(event.target.value)}
      />
      <p className="hint">
        Run these in an empty directory on the development host. The daemon
        keeps its own token in <code>angelia-daemon</code> beside the token
        file.
      </p>
      <div className="join-token-value">
        <pre aria-label="Command">
          <code>{invocation}</code>
        </pre>
        <CopyButton text={invocation} label="Copy the command" />
      </div>
      {platform.coordinatorUrl === undefined && (
        <p className="hint">
          Put the coordinator address from the app's settings in place of{" "}
          <code>COORDINATOR_URL</code>.
        </p>
      )}
      <p className="hint">
        On a host with the Angelia module, set <code>joinTokenFile</code> to the
        token file instead. Remove the file once the daemon is listed.
      </p>
      <button type="button" className="secondary" onClick={onDone}>
        Done
      </button>
    </section>
  );
}

/** One listed daemon, with its state and a revoke that asks first. */
function DaemonItem({ daemon }: { daemon: DaemonInfo }) {
  const { details } = useLayout();
  const queryClient = useQueryClient();
  const [confirming, setConfirming] = useState(false);
  const revoke = useMutation({
    mutationFn: () => api.revokeDaemon(daemon.id),
    onSuccess: async () => {
      setConfirming(false);
      await queryClient.invalidateQueries({ queryKey: daemonsQuery.queryKey });
    },
  });
  const name = daemon.name ?? daemon.id;
  const state = daemonState(daemon);

  return (
    <li aria-label={name}>
      <span className="harness-name">
        {name}
        {(details || daemon.name === null) && (
          <span className="hint">
            {daemon.name !== null && `${daemon.id} · `}
            Enrolled {formatTime(daemon.enrolled_at)}
          </span>
        )}
      </span>
      <span className="daemon-actions">
        {state === "connected" && (
          <span className="harness-ready">
            <Icon name="check" /> Connected
          </span>
        )}
        {state === "disconnected" && (
          <span className="hint">Not connected</span>
        )}
        {state === "revoked" && daemon.revoked_at !== null && (
          <span className="hint">Revoked {formatTime(daemon.revoked_at)}</span>
        )}
        {state !== "revoked" && !confirming && (
          <button
            type="button"
            className="secondary"
            aria-label={`Revoke ${name}`}
            onClick={() => setConfirming(true)}
          >
            Revoke
          </button>
        )}
      </span>
      {confirming && (
        <div
          className="daemon-confirm"
          role="group"
          aria-label={`Revoke ${name}`}
        >
          <p>
            Revoking closes the connections of {name} and ends its token. The
            host needs a new join token to enroll again.
          </p>
          {revoke.isError && (
            <p role="alert" className="error">
              {describeApiError(revoke.error)}
            </p>
          )}
          <button
            type="button"
            className="danger"
            disabled={revoke.isPending}
            onClick={() => revoke.mutate()}
          >
            Revoke daemon
          </button>
          <button
            type="button"
            className="secondary"
            onClick={() => {
              setConfirming(false);
              revoke.reset();
            }}
          >
            Cancel
          </button>
        </div>
      )}
    </li>
  );
}

/** Settings, Daemons, for the owner alone. */
export function DaemonsPage() {
  const queryClient = useQueryClient();
  const daemons = useQuery({
    ...daemonsQuery,
    refetchInterval: LIST_INTERVAL_MS,
  });
  // The token stays in this page's state alone, so leaving the page drops it.
  const [minted, setMinted] = useState<JoinToken | undefined>();
  const mint = useMutation({
    mutationFn: () => api.mintJoinToken(),
    gcTime: 0,
    onSuccess: (token) => {
      setMinted(token);
      void queryClient.invalidateQueries({ queryKey: daemonsQuery.queryKey });
    },
  });

  if (forbidden(daemons.error)) return <Navigate to="/settings" replace />;
  const list = daemons.data?.daemons ?? [];

  return (
    <section
      className="settings daemons-settings"
      aria-labelledby="daemons-title"
    >
      <div className="toolbar">
        <h2 id="daemons-title">
          <Icon name="term" />
          Daemons
        </h2>
        <button
          type="button"
          className="secondary"
          disabled={daemons.isFetching}
          onClick={() => void daemons.refetch()}
        >
          <Icon name="reload" />
          List again
        </button>
      </div>
      <div className="settings-body">
        <section className="panel" aria-labelledby="enroll-title">
          <h3 id="enroll-title">Enroll a daemon</h3>
          <p className="hint">
            A join token enrolls one development host within an hour.
          </p>
          {mint.isError && (
            <p role="alert" className="error">
              {describeApiError(mint.error)}
            </p>
          )}
          {minted === undefined ? (
            <button
              type="button"
              disabled={mint.isPending}
              onClick={() => mint.mutate()}
            >
              Mint a join token
            </button>
          ) : (
            <Minted
              minted={minted}
              onDone={() => {
                setMinted(undefined);
                mint.reset();
              }}
            />
          )}
        </section>
        <section className="panel" aria-labelledby="enrolled-title">
          <h3 id="enrolled-title">Enrolled daemons</h3>
          {daemons.isError && (
            <p role="alert" className="error">
              {describeApiError(daemons.error)}
            </p>
          )}
          {daemons.isSuccess && list.length === 0 && (
            <p className="hint">No daemon has enrolled yet.</p>
          )}
          {list.length > 0 && (
            <ul className="harness-list" aria-label="Enrolled daemons">
              {list.map((daemon) => (
                <DaemonItem key={daemon.id} daemon={daemon} />
              ))}
            </ul>
          )}
        </section>
      </div>
    </section>
  );
}
