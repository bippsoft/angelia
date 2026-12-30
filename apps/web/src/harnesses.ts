// What each daemon answered to `harness/list` under ADR 0080, which the
// composer controls, the first turn of a new task and Settings, Models and
// agents read. The page asks each daemon once per session, since the daemon
// keeps its own list for 10 minutes, and Settings can ask again. A daemon
// that does not handle the method reports no harness, so it gets no
// controls and no `model`, `thinking` or `mode`.
import { describeError, errorCode, RpcError } from "@angelia/client";
import type { DaemonId, Harness } from "@angelia/protocol";
import { useEffect, useSyncExternalStore } from "react";

import { client } from "./connection.ts";

export type HarnessOffer =
  | { status: "listing" }
  | { status: "listed"; harnesses: Harness[] }
  | { status: "failed"; message: string };

let offers: ReadonlyMap<DaemonId, HarnessOffer> = new Map();
const pending = new Map<DaemonId, Promise<Harness[] | undefined>>();
const listeners = new Set<() => void>();

function set(daemon: DaemonId, offer: HarnessOffer): void {
  offers = new Map(offers).set(daemon, offer);
  listeners.forEach((listener) => listener());
}

/**
 * The harnesses `daemon` reports, asking it when the page has no answer or
 * when `again` is set. It resolves with `undefined` when the request fails.
 */
export function listHarnesses(
  daemon: DaemonId,
  again = false,
): Promise<Harness[] | undefined> {
  const held = offers.get(daemon);
  if (held?.status === "listed" && !again)
    return Promise.resolve(held.harnesses);
  const running = pending.get(daemon);
  if (running !== undefined) return running;
  set(daemon, { status: "listing" });
  const asked = client
    .request("harness/list", {}, { daemon })
    .then(
      ({ harnesses }) => harnesses,
      (error: unknown) => {
        if (
          error instanceof RpcError &&
          error.code === errorCode.methodNotFound
        )
          return [];
        throw error;
      },
    )
    .then(
      (harnesses) => {
        set(daemon, { status: "listed", harnesses });
        return harnesses;
      },
      (error: unknown) => {
        set(daemon, { status: "failed", message: describeError(error) });
        return undefined;
      },
    )
    .finally(() => pending.delete(daemon));
  pending.set(daemon, asked);
  return asked;
}

function useOffers(): ReadonlyMap<DaemonId, HarnessOffer> {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => offers,
  );
}

/** What each daemon in `daemons` reports, asking those not yet asked. */
export function useHarnessOffers(
  daemons: readonly DaemonId[],
): ReadonlyMap<DaemonId, HarnessOffer> {
  const held = useOffers();
  const key = daemons.join("\n");
  useEffect(() => {
    for (const daemon of key.split("\n"))
      if (daemon !== "" && !offers.has(daemon)) void listHarnesses(daemon);
  }, [key]);
  return held;
}

/** The harnesses `daemon` reports, or `undefined` until it answers. */
export function useHarnesses(daemon: DaemonId): Harness[] | undefined {
  const offer = useHarnessOffers([daemon]).get(daemon);
  return offer?.status === "listed" ? offer.harnesses : undefined;
}

/** Forgets every answer, for the next user to log in. */
export function resetHarnesses(): void {
  offers = new Map();
  pending.clear();
  listeners.forEach((listener) => listener());
}
