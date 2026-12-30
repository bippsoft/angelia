// The committer identity of the Land form under ADR 0090. The user enters it
// once, and every later landing starts from it. Until the coordinator stores
// settings of the user, it stays in `localStorage` under `angelia.committer`
// as the choices of ADR 0092 do.
import type { CommitIdentity } from "@angelia/client";
import { useSyncExternalStore } from "react";

const COMMITTER_KEY = "angelia.committer";

function read(): CommitIdentity | undefined {
  try {
    const value: unknown = JSON.parse(
      localStorage.getItem(COMMITTER_KEY) ?? "",
    );
    if (
      typeof value === "object" &&
      value !== null &&
      "name" in value &&
      "email" in value &&
      typeof value.name === "string" &&
      typeof value.email === "string"
    )
      return { name: value.name, email: value.email };
  } catch {
    // Nothing stored, or text that is not JSON.
  }
  return undefined;
}

let committer = read();
const listeners = new Set<() => void>();

/** Keeps `identity` as the committer the next Land form starts from. */
export function setCommitter(identity: CommitIdentity): void {
  committer = { name: identity.name.trim(), email: identity.email.trim() };
  localStorage.setItem(COMMITTER_KEY, JSON.stringify(committer));
  listeners.forEach((listener) => listener());
}

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

/** The committer the user entered last, absent until the first landing. */
export function useCommitter(): CommitIdentity | undefined {
  return useSyncExternalStore(subscribe, () => committer);
}
