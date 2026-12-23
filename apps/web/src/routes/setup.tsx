import { ApiError } from "@angelia/client";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { api, sessionKey, statusQuery } from "../connection.ts";
import { describeApiError } from "../messages.ts";

/** The shortest password the coordinator accepts, from ADR 0039. */
const MIN_PASSWORD_CHARS = 15;

export function SetupPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [token, setToken] = useState("");
  const [username, setUsername] = useState("owner");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [problem, setProblem] = useState<string>();

  const bootstrap = useMutation({
    mutationFn: () =>
      api.bootstrap({
        token: token.trim(),
        password,
        username: username.trim(),
        ...(displayName.trim() === ""
          ? {}
          : { display_name: displayName.trim() }),
      }),
    onSuccess: async () => {
      queryClient.setQueryData(statusQuery.queryKey, (status) =>
        status === undefined ? status : { ...status, owner_exists: true },
      );
      queryClient.removeQueries({ queryKey: sessionKey });
      await navigate({ to: "/" });
    },
    onError: (error) => {
      if (error instanceof ApiError && error.code === "owner_exists") {
        void queryClient.invalidateQueries({ queryKey: statusQuery.queryKey });
      }
    },
  });

  const ownerExists =
    bootstrap.error instanceof ApiError &&
    bootstrap.error.code === "owner_exists";

  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <h2>Set up the owner account</h2>
      <p>
        The coordinator printed a bootstrap token in its log when it started, or
        read it from its configured <code>bootstrapTokenFile</code>. It is valid
        for one hour.
      </p>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if ([...password].length < MIN_PASSWORD_CHARS) {
            setProblem(
              `The password needs at least ${MIN_PASSWORD_CHARS} characters.`,
            );
          } else if (password !== confirmation) {
            setProblem("The two passwords differ.");
          } else {
            setProblem(undefined);
            bootstrap.mutate();
          }
        }}
      >
        <label>
          Bootstrap token
          <input
            name="token"
            autoComplete="off"
            spellCheck={false}
            required
            autoFocus
            value={token}
            onChange={(event) => setToken(event.target.value)}
          />
        </label>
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
          Display name
          <input
            name="display_name"
            autoComplete="name"
            value={displayName}
            onChange={(event) => setDisplayName(event.target.value)}
          />
        </label>
        <label>
          Password
          <input
            name="password"
            type="password"
            autoComplete="new-password"
            required
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
        </label>
        <label>
          Confirm password
          <input
            name="confirmation"
            type="password"
            autoComplete="new-password"
            required
            value={confirmation}
            onChange={(event) => setConfirmation(event.target.value)}
          />
        </label>
        <p className="hint">At least {MIN_PASSWORD_CHARS} characters.</p>
        {(problem !== undefined || bootstrap.isError) && (
          <p role="alert" className="error">
            {problem ?? describeApiError(bootstrap.error)}
            {ownerExists && (
              <>
                {" "}
                <Link to="/login">Go to login</Link>
              </>
            )}
          </p>
        )}
        <button type="submit" disabled={bootstrap.isPending}>
          {bootstrap.isPending
            ? "Creating the owner"
            : "Create the owner and log in"}
        </button>
      </form>
    </main>
  );
}
