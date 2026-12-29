// The services every screen shares: one HTTP API, one protocol client and
// one query cache for the page's coordinator.
import {
  type CloseReason,
  ConnectionClosedError,
  type ConnectionState,
  type ProtocolProblem,
  ProtocolClient,
} from "@angelia/client";
import type { AccountSession, TenantId } from "@angelia/protocol";
import {
  QueryClient,
  queryOptions,
  skipToken,
  useQuery,
} from "@tanstack/react-query";
import { useSyncExternalStore } from "react";

import { notifyFrom, platform } from "./platform.ts";
import { forgetSent } from "./prompt-history.ts";

export const api = platform.api;

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: { retry: false, refetchOnWindowFocus: false },
  },
});

export const client = new ProtocolClient({
  url: platform.websocketUrl,
  connect: platform.connect,
  diagnose: async (): Promise<CloseReason | undefined> => {
    const refusal = await api.probeUpgrade();
    if (refusal === undefined) return undefined;
    if (refusal.status === 401)
      return { kind: "unauthenticated", message: refusal.message };
    return {
      kind: "refused",
      status: refusal.status,
      code: refusal.code,
      message: refusal.message,
    };
  },
});

export const statusQuery = queryOptions({
  queryKey: ["status"],
  queryFn: () => api.status(),
  staleTime: 10_000,
});

export const sessionKey = ["session"] as const;

/**
 * Connects the protocol client and reads the session over it. The cookie
 * is HttpOnly, so a working connection is how the app learns it is logged in.
 */
export function sessionQuery(tenant: TenantId) {
  return queryOptions({
    queryKey: sessionKey,
    queryFn: (): Promise<AccountSession> => {
      client.start(tenant);
      return client.request("account/session", {});
    },
    staleTime: Infinity,
  });
}

// The session is the one subscription until subscription methods exist. It
// is re-read after every reconnect, so the expiry shown stays current.
client.subscribe({
  method: "account/session",
  params: {},
  onResult: (session) => queryClient.setQueryData(sessionKey, session),
});

notifyFrom(client);

// A session that expires, is refused or logs out elsewhere takes the
// device's prompt history with it, as logging out here does.
client.onState((state) => {
  if (state.status !== "closed") return;
  const { kind } = state.reason;
  if (
    kind === "session_expired" ||
    kind === "logged_out" ||
    kind === "unauthenticated"
  )
    forgetSent();
});

/** Close reasons that send the user back to the login screen. */
export type LoginReason = "session_expired" | "logged_out" | "unauthenticated";

export function loginReason(error: unknown): LoginReason | undefined {
  if (!(error instanceof ConnectionClosedError)) return undefined;
  const { kind } = error.reason;
  return kind === "session_expired" ||
    kind === "logged_out" ||
    kind === "unauthenticated"
    ? kind
    : undefined;
}

export function useConnectionState(): ConnectionState {
  return useSyncExternalStore(
    (notify) => client.onState(notify),
    () => client.state,
  );
}

/** The protocol problems reported since the page loaded, newest last. */
const problems = {
  list: [] as readonly (ProtocolProblem & { id: number })[],
  listeners: new Set<() => void>(),
  next: 1,
};

client.onProblem((problem) => {
  problems.list = [...problems.list, { ...problem, id: problems.next++ }].slice(
    -5,
  );
  problems.listeners.forEach((listener) => listener());
});

export function dismissProblem(id: number): void {
  problems.list = problems.list.filter((problem) => problem.id !== id);
  problems.listeners.forEach((listener) => listener());
}

export function useProblems(): readonly (ProtocolProblem & { id: number })[] {
  return useSyncExternalStore(
    (notify) => {
      problems.listeners.add(notify);
      return () => problems.listeners.delete(notify);
    },
    () => problems.list,
  );
}

/** The session of the shell, which a reconnect refreshes. */
export function useSession(): AccountSession | undefined {
  return useQuery<AccountSession>({ queryKey: sessionKey, queryFn: skipToken })
    .data;
}
