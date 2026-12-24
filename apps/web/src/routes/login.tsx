import { logInWithPasskey } from "@angelia/client";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { getRouteApi, useRouter } from "@tanstack/react-router";
import { useState } from "react";

import {
  api,
  type LoginReason,
  sessionKey,
  statusQuery,
} from "../connection.ts";
import { describeApiError } from "../messages.ts";
import { platform } from "../platform.ts";

const route = getRouteApi("/login");

const notices: Record<LoginReason, string> = {
  session_expired: "Your session expired. Log in again.",
  logged_out: "This session was logged out. Log in again.",
  unauthenticated:
    "The coordinator no longer accepts this session. Log in again.",
};

export function LoginPage() {
  const search = route.useSearch();
  const router = useRouter();
  const queryClient = useQueryClient();
  const [username, setUsername] = useState("owner");
  const [password, setPassword] = useState("");

  const status = useQuery(statusQuery);
  const loggedIn = () => {
    queryClient.removeQueries({ queryKey: sessionKey });
    router.history.push(search.redirect ?? "/");
  };

  const login = useMutation({
    mutationFn: () => api.login({ username, password }),
    onSuccess: loggedIn,
  });

  const passkey = useMutation({
    mutationFn: () => logInWithPasskey(api, navigator.credentials),
    onSuccess: loggedIn,
  });

  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <h2>Log in</h2>
      {search.reason !== undefined && (
        <p role="status" className="notice">
          {notices[search.reason]}
        </p>
      )}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          login.mutate();
        }}
      >
        <label>
          Username
          <input
            name="username"
            autoComplete="username"
            required
            value={username}
            onChange={(event) => setUsername(event.target.value)}
          />
        </label>
        <label>
          Password
          <input
            name="password"
            type="password"
            autoComplete="current-password"
            required
            autoFocus
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
        </label>
        {login.isError && (
          <p role="alert" className="error">
            {describeApiError(login.error)}
          </p>
        )}
        <button type="submit" disabled={login.isPending || passkey.isPending}>
          {login.isPending ? "Logging in" : "Log in"}
        </button>
      </form>
      {platform.passkeys && status.data?.passkeys === true && (
        <div className="alternative">
          <button
            type="button"
            onClick={() => passkey.mutate()}
            disabled={login.isPending || passkey.isPending}
          >
            {passkey.isPending
              ? "Waiting for the passkey"
              : "Log in with a passkey"}
          </button>
          {passkey.isError && (
            <p role="alert" className="error">
              {describeApiError(passkey.error)}
            </p>
          )}
        </div>
      )}
    </main>
  );
}
