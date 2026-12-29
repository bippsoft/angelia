// The prompts this device sent, which the composer's history search reads
// under ADR 0087. Each user's prompts are kept in `localStorage` under
// `angelia.prompt_history.<user id>` as a JSON array of strings, newest
// first, at most `HISTORY_LIMIT` of them. Every end of the session removes
// them all, whether the user logs out or the session expires or is refused.
import { HISTORY_LIMIT, rememberPrompt } from "@angelia/client";
import { useSyncExternalStore } from "react";

const HISTORY_PREFIX = "angelia.prompt_history";
const NONE: readonly string[] = [];

function key(user: string): string {
  return `${HISTORY_PREFIX}.${user}`;
}

function stored(user: string): readonly string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key(user)) ?? "");
    return Array.isArray(value)
      ? value
          .filter((entry): entry is string => typeof entry === "string")
          .slice(0, HISTORY_LIMIT)
      : NONE;
  } catch {
    return NONE;
  }
}

const histories = new Map<string, readonly string[]>();
const listeners = new Set<() => void>();

function historyOf(user: string): readonly string[] {
  let history = histories.get(user);
  if (history === undefined) {
    history = stored(user);
    histories.set(user, history);
  }
  return history;
}

function changed(): void {
  listeners.forEach((listener) => listener());
}

/** Puts `prompt` first in the history of `user` on this device. */
export function rememberSent(user: string, prompt: string): void {
  const next = rememberPrompt(historyOf(user), prompt);
  try {
    localStorage.setItem(key(user), JSON.stringify(next));
  } catch {
    // A full store keeps the history for this page alone.
  }
  histories.set(user, next);
  changed();
}

/**
 * Removes the history of every user on this device, which each end of the
 * session does, so the next person on the browser profile finds none.
 */
export function forgetSent(): void {
  try {
    const keys: string[] = [];
    for (let at = 0; at < localStorage.length; at++) {
      const name = localStorage.key(at);
      if (name?.startsWith(HISTORY_PREFIX)) keys.push(name);
    }
    keys.forEach((name) => localStorage.removeItem(name));
  } catch {
    // Without a store there is nothing kept to remove.
  }
  histories.clear();
  changed();
}

/** The prompts this device sent for `user`, newest first. */
export function useSentPrompts(user: string | undefined): readonly string[] {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => (user === undefined ? NONE : historyOf(user)),
  );
}
