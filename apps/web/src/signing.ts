// The signing requests waiting on this device under ADR 0072 and ADR 0079.
// Only a platform that signs registers the handler, so the web client
// answers `signing/request` with method not found and never shows it. The
// handler's answer waits until the user acts. A decline answers with an
// error, and the signer of #64 will answer with the signature. A request
// that waits longer than the daemon's 15 minutes leaves the list unanswered.
import {
  errorCode,
  type LandingDiff,
  readLandingDiff,
  reviewSigningRequest,
  RpcError,
  type SigningReview,
} from "@angelia/client";
import type { SigningResult } from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";
import { platform } from "./platform.ts";

/** How long the daemon keeps a request under ADR 0072. */
const EXPIRY_MS = 15 * 60 * 1000;

export type DiffView =
  | { status: "loading" }
  | { status: "loaded"; diff: LandingDiff }
  | { status: "failed"; error: string };

export interface SigningView {
  review: SigningReview;
  /** When the request arrived, in milliseconds since the epoch. */
  received: number;
  diff: DiffView;
}

interface Entry {
  view: SigningView;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

const entries = new Map<string, Entry>();
let views: readonly SigningView[] = [];
const listeners = new Set<() => void>();

function publish(): void {
  views = [...entries.values()].map((entry) => entry.view);
  listeners.forEach((listener) => listener());
}

function remove(nonce: string): Entry | undefined {
  const entry = entries.get(nonce);
  if (entry === undefined) return undefined;
  clearTimeout(entry.timer);
  entries.delete(nonce);
  publish();
  return entry;
}

function setDiff(nonce: string, diff: DiffView): void {
  const entry = entries.get(nonce);
  if (entry === undefined) return;
  entry.view = { ...entry.view, diff };
  publish();
}

function loadDiff(review: SigningReview): DiffView {
  const nonce = review.binding.nonce;
  if (review.commit === undefined || review.daemon === undefined)
    return {
      status: "failed",
      error: "The request names no tree or no daemon, so it has no diff.",
    };
  readLandingDiff(client, review).then(
    (diff) => setDiff(nonce, { status: "loaded", diff }),
    (error: unknown) =>
      setDiff(nonce, {
        status: "failed",
        error: error instanceof Error ? error.message : String(error),
      }),
  );
  return { status: "loading" };
}

/** Answers `signing/request` on a platform that signs. */
export function listenForSigning(): void {
  if (!platform.signing) return;
  client.handle(
    "signing/request",
    (params, routing) =>
      new Promise<SigningResult>((_resolve, reject) => {
        const nonce = params.binding.nonce;
        if (entries.has(nonce))
          throw new RpcError("signing/request", {
            code: errorCode.invalidRequest,
            message: "a request with this nonce already waits on this device",
          });
        const review = reviewSigningRequest(params, routing);
        const timer = setTimeout(() => remove(nonce), EXPIRY_MS);
        entries.set(nonce, {
          view: { review, received: Date.now(), diff: { status: "loading" } },
          reject,
          timer,
        });
        setDiff(nonce, loadDiff(review));
      }),
  );
}

/**
 * Declines a request, naming what blocked it when something did. ADR 0072
 * names no code for a decline, and the daemon reads any error as one.
 */
export function declineSigning(nonce: string): void {
  const entry = remove(nonce);
  if (entry === undefined) return;
  const { problems } = entry.view.review;
  entry.reject(
    new RpcError("signing/request", {
      code: errorCode.invalidParams,
      message:
        problems.length === 0
          ? "the user declined to sign"
          : `the user declined to sign, since ${problems.join(" ")}`,
    }),
  );
}

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

export function useSigningRequests(): readonly SigningView[] {
  return useSyncExternalStore(subscribe, () => views);
}

export function useSigningRequest(
  nonce: string | undefined,
): SigningView | undefined {
  return useSyncExternalStore(subscribe, () =>
    views.find((view) => view.review.binding.nonce === nonce),
  );
}
