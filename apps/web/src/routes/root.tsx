import { client, sessionKey } from "../connection.ts";
import { useQueryClient } from "@tanstack/react-query";
import {
  type ErrorComponentProps,
  Link,
  Outlet,
  useRouter,
} from "@tanstack/react-router";
import { useEffect } from "react";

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

  return <Outlet />;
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
