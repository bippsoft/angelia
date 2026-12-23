import { ApiError, type PasskeyInfo, registerPasskey } from "@angelia/client";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";

import { api } from "../connection.ts";
import { describeApiError } from "../messages.ts";

const passkeysKey = ["passkeys"] as const;

function formatTime(seconds: number): string {
  return new Date(seconds * 1000).toLocaleString();
}

function describePasswordError(error: unknown): string {
  return error instanceof ApiError && error.code === "invalid_credentials"
    ? "The password is wrong."
    : describeApiError(error);
}

/**
 * One registered passkey, with a button that asks for the password and
 * then removes it.
 */
function PasskeyItem({ passkey }: { passkey: PasskeyInfo }) {
  const queryClient = useQueryClient();
  const [confirming, setConfirming] = useState(false);
  const [password, setPassword] = useState("");
  const remove = useMutation({
    mutationFn: () => api.removePasskey(passkey.id, password),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: passkeysKey });
    },
  });

  const added = `Added ${formatTime(passkey.created_at)}`;
  return (
    <li>
      {added}
      {passkey.last_used_at === null
        ? ", not used yet"
        : `, last used ${formatTime(passkey.last_used_at)}`}
      {!confirming && (
        <button
          type="button"
          aria-label={`Remove the passkey ${added.toLowerCase()}`}
          onClick={() => setConfirming(true)}
        >
          Remove
        </button>
      )}
      {confirming && (
        <form
          aria-label="Remove passkey"
          onSubmit={(event) => {
            event.preventDefault();
            remove.mutate();
          }}
        >
          <label>
            Password to remove this passkey
            <input
              name="current-password"
              type="password"
              autoComplete="current-password"
              required
              value={password}
              onChange={(event) => setPassword(event.target.value)}
            />
          </label>
          {remove.isError && (
            <p role="alert" className="error">
              {describePasswordError(remove.error)}
            </p>
          )}
          <button type="submit" disabled={remove.isPending}>
            Remove passkey
          </button>
          <button
            type="button"
            onClick={() => {
              setConfirming(false);
              setPassword("");
              remove.reset();
            }}
          >
            Cancel
          </button>
        </form>
      )}
    </li>
  );
}

/** The user's passkeys, and a form that adds one after the password. */
export function PasskeySection() {
  const queryClient = useQueryClient();
  const [password, setPassword] = useState("");
  const passkeys = useQuery({
    queryKey: passkeysKey,
    queryFn: () => api.passkeys(),
  });

  const add = useMutation({
    mutationFn: () => registerPasskey(api, password, navigator.credentials),
    onSuccess: async () => {
      setPassword("");
      await queryClient.invalidateQueries({ queryKey: passkeysKey });
    },
  });

  const list = passkeys.data?.passkeys ?? [];
  return (
    <section className="passkeys" aria-labelledby="passkeys-heading">
      <h3 id="passkeys-heading">Passkeys</h3>
      {passkeys.isError && (
        <p role="alert" className="error">
          {describeApiError(passkeys.error)}
        </p>
      )}
      {passkeys.isSuccess && list.length === 0 && (
        <p>No passkey is registered. Add one to log in without the password.</p>
      )}
      {list.length > 0 && (
        <ul aria-label="Registered passkeys">
          {list.map((passkey) => (
            <PasskeyItem key={passkey.id} passkey={passkey} />
          ))}
        </ul>
      )}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          add.mutate();
        }}
      >
        <label>
          Current password
          <input
            name="current-password"
            type="password"
            autoComplete="current-password"
            required
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
        </label>
        {add.isError && (
          <p role="alert" className="error">
            {describePasswordError(add.error)}
          </p>
        )}
        {add.isSuccess && (
          <p role="status" className="notice">
            The passkey was added.
          </p>
        )}
        <button type="submit" disabled={add.isPending}>
          {add.isPending ? "Waiting for the passkey" : "Add a passkey"}
        </button>
      </form>
    </section>
  );
}
