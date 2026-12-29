// The signing requests waiting on this device under ADR 0072, ADR 0079 and
// ADR 0082. Only a platform that signs registers the handler, so the web
// client answers `signing/request` with method not found and never shows
// it. The handler's answer waits until the user acts. A decline answers
// with an error, and a signature from the local `gpg` answers with the
// binding and the signature. A request that waits longer than the daemon's
// 15 minutes leaves the list unanswered.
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
import { platform, type SignFailure, type SigningKey } from "./platform.ts";

/** How long the daemon keeps a request under ADR 0072. */
export const EXPIRY_MS = 15 * 60 * 1000;

export type DiffView =
  | { status: "loading" }
  | { status: "loaded"; diff: LandingDiff }
  | { status: "failed"; error: string };

export type KeyView =
  | { status: "loading" }
  | { status: "loaded"; key: SigningKey }
  | { status: "failed"; error: string };

/** The signature of a request, which `gpg` makes while it waits. */
export type SignatureView =
  { status: "idle"; note?: string } | { status: "waiting" };

export interface SigningView {
  review: SigningReview;
  /** When the request arrived, in milliseconds since the epoch. */
  received: number;
  diff: DiffView;
  key: KeyView;
  signature: SignatureView;
}

/** How a request ended on this device, which the screen still shows. */
export interface SettledView {
  signed: boolean;
  message: string;
}

interface Entry {
  view: SigningView;
  resolve: (result: SigningResult) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

const entries = new Map<string, Entry>();
const settled = new Map<string, SettledView>();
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
  if (entry.view.signature.status === "waiting") platform.signer?.cancel(nonce);
  publish();
  return entry;
}

function settle(nonce: string, outcome: SettledView): Entry | undefined {
  const entry = remove(nonce);
  settled.set(nonce, outcome);
  setTimeout(() => {
    settled.delete(nonce);
    publish();
  }, EXPIRY_MS);
  publish();
  return entry;
}

function update(nonce: string, change: Partial<SigningView>): void {
  const entry = entries.get(nonce);
  if (entry === undefined) return;
  entry.view = { ...entry.view, ...change };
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
    (diff) => update(nonce, { diff: { status: "loaded", diff } }),
    (error: unknown) =>
      update(nonce, {
        diff: {
          status: "failed",
          error: error instanceof Error ? error.message : String(error),
        },
      }),
  );
  return { status: "loading" };
}

function loadKey(nonce: string): void {
  platform.signer?.key().then(
    (key) => update(nonce, { key: { status: "loaded", key } }),
    (error: unknown) =>
      update(nonce, { key: { status: "failed", error: String(error) } }),
  );
}

/** What blocks signing, from the checks of the request and of its diff. */
export function signingBlockers(view: SigningView): readonly string[] {
  const { diff } = view;
  return [
    ...view.review.problems,
    ...(diff.status === "loaded" ? diff.diff.problems : []),
    ...(diff.status === "failed"
      ? [`The diff did not load, since ${diff.error}`]
      : []),
  ];
}

/** Whether the request can be signed now. */
export function signable(view: SigningView): boolean {
  return (
    platform.signer !== undefined &&
    view.diff.status === "loaded" &&
    signingBlockers(view).length === 0
  );
}

/** Answers `signing/request` on a platform that signs. */
export function listenForSigning(): void {
  if (!platform.signing) return;
  client.handle(
    "signing/request",
    (params, routing) =>
      new Promise<SigningResult>((resolve, reject) => {
        const nonce = params.binding.nonce;
        if (entries.has(nonce))
          throw new RpcError("signing/request", {
            code: errorCode.invalidRequest,
            message: "a request with this nonce already waits on this device",
          });
        const review = reviewSigningRequest(params, routing);
        const timer = setTimeout(() => remove(nonce), EXPIRY_MS);
        entries.set(nonce, {
          view: {
            review,
            received: Date.now(),
            diff: { status: "loading" },
            key: { status: "loading" },
            signature: { status: "idle" },
          },
          resolve,
          reject,
          timer,
        });
        update(nonce, { diff: loadDiff(review) });
        loadKey(nonce);
      }),
  );
}

function failure(error: unknown): SignFailure {
  if (typeof error === "object" && error !== null && "kind" in error)
    return error as SignFailure;
  return { kind: "unavailable", message: String(error) };
}

/**
 * Signs the payload of the reviewed request through the local `gpg`. The
 * signer gets the payload of the same review the screen checked, so the
 * bytes signed are the bytes parsed. A timeout or a refusal by `gpg` ends
 * the request with an error that says why, under ADR 0082.
 */
export function signRequest(nonce: string): void {
  const entry = entries.get(nonce);
  const signer = platform.signer;
  if (entry === undefined || signer === undefined) return;
  const { view } = entry;
  if (view.signature.status === "waiting" || !signable(view)) return;
  const { binding, payload } = view.review;
  update(nonce, { signature: { status: "waiting" } });
  signer.sign(binding.nonce, payload).then(
    (signature) => {
      if (entries.get(nonce) !== entry) return;
      settle(nonce, {
        signed: true,
        message:
          "Signed. The daemon verifies the signature and lands the commit.",
      });
      entry.resolve({ binding, signature });
    },
    (error: unknown) => {
      if (entries.get(nonce) !== entry) return;
      const { kind, message } = failure(error);
      if (kind === "canceled" || kind === "unavailable") {
        update(nonce, { signature: { status: "idle", note: message } });
        return;
      }
      settle(nonce, { signed: false, message });
      entry.reject(
        new RpcError("signing/request", {
          code: errorCode.signerFailed,
          message,
        }),
      );
    },
  );
}

/** Stops the `gpg` that signs the request, which stays open. */
export function cancelSigning(nonce: string): void {
  if (entries.get(nonce)?.view.signature.status === "waiting")
    platform.signer?.cancel(nonce);
}

/**
 * Declines a request, naming what blocked it when something did. ADR 0072
 * names no code for a decline, and the daemon reads any error as one.
 */
export function declineSigning(nonce: string): void {
  const entry = entries.get(nonce);
  if (entry === undefined || entry.view.signature.status === "waiting") return;
  remove(nonce);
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

export function useSettledSigning(
  nonce: string | undefined,
): SettledView | undefined {
  return useSyncExternalStore(subscribe, () =>
    nonce === undefined ? undefined : settled.get(nonce),
  );
}
