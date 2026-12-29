// The review of the open task under ADR 0063, ADR 0075 and ADR 0088. The
// view reads the diff and the drafts when it opens, saves each change to the
// drafts with `review/save`, and sends them with `review/submit`. The marks
// of files viewed and the choice of split or unified view stay on the device
// in `localStorage`, beside the keys of ADR 0060.
import {
  describeError,
  diffDigest,
  errorCode,
  isReview,
  readReviewDiff,
  type ReviewDiff,
  type ReviewEdit,
  RpcError,
  saveReviewEdit,
} from "@angelia/client";
import type {
  Review,
  Task,
  TaskId,
  WorkspaceFileChange,
} from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";

export interface ReviewView {
  /** The diff, absent until its pages are read. */
  diff: ReviewDiff | undefined;
  /** The drafts, absent until `review/read` answers. */
  review: Review | undefined;
  /** Why reading the diff or the drafts failed. */
  loadError: string | undefined;
  /** A save or a send that has not answered yet. */
  busy: "saving" | "sending" | undefined;
  /** Why the last save or send failed. */
  error: string | undefined;
  /** The last batch sent, with the turn it started. */
  sent: { turn: string; count: number } | undefined;
}

const NONE: ReviewView = {
  diff: undefined,
  review: undefined,
  loadError: undefined,
  busy: undefined,
  error: undefined,
  sent: undefined,
};

let views: ReadonlyMap<TaskId, ReviewView> = new Map();
const listeners = new Set<() => void>();

function publish(): void {
  listeners.forEach((listener) => listener());
}

function update(id: TaskId, change: Partial<ReviewView>): void {
  const next = new Map(views);
  next.set(id, { ...(views.get(id) ?? NONE), ...change });
  views = next;
  publish();
}

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

/** Reads the diff and the drafts of a task, keeping what was read before. */
export async function loadReview(task: Task): Promise<void> {
  update(task.id, { loadError: undefined });
  const [diff, review] = await Promise.allSettled([
    readReviewDiff(client, task.id, task.daemon),
    client.request("review/read", { task: task.id }, { daemon: task.daemon }),
  ]);
  const failed = [diff, review].find((result) => result.status === "rejected");
  update(task.id, {
    ...(diff.status === "fulfilled" ? { diff: diff.value } : {}),
    ...(review.status === "fulfilled" ? { review: review.value } : {}),
    loadError: failed === undefined ? undefined : describeError(failed.reason),
  });
}

/** Saves one change to the drafts and reports whether it was stored. */
export async function editDrafts(
  task: Task,
  edit: ReviewEdit,
): Promise<boolean> {
  const held = views.get(task.id)?.review;
  if (held === undefined) return false;
  update(task.id, { busy: "saving", error: undefined });
  try {
    const review = await saveReviewEdit(client, task.daemon, held, edit);
    update(task.id, { review, busy: undefined });
    return true;
  } catch (error) {
    update(task.id, {
      busy: undefined,
      error: `The draft was not saved. ${describeError(error)}`,
    });
    return false;
  }
}

/**
 * Sends the drafts the page shows as one turn. A stale revision shows the
 * daemon's drafts instead, so the reviewer reads them before sending.
 */
export async function sendDrafts(
  task: Task,
  message: string,
): Promise<boolean> {
  const held = views.get(task.id)?.review;
  if (held === undefined || held.comments.length === 0) return false;
  update(task.id, { busy: "sending", error: undefined, sent: undefined });
  try {
    const result = await client.request(
      "review/submit",
      {
        task: task.id,
        revision: held.revision,
        message: message.trim() === "" ? null : message,
        agent: task.agent,
      },
      { daemon: task.daemon },
    );
    update(task.id, {
      review: result.review,
      busy: undefined,
      sent: {
        turn: result.turn,
        count: held.comments.length - result.review.comments.length,
      },
    });
    return true;
  } catch (error) {
    if (
      error instanceof RpcError &&
      error.code === errorCode.reviewStale &&
      isReview(error.data)
    ) {
      update(task.id, {
        review: error.data,
        busy: undefined,
        error:
          "The drafts changed since this page read them. Check them and send again.",
      });
      return false;
    }
    update(task.id, {
      busy: undefined,
      error: `The comments were not sent. ${describeError(error)}`,
    });
    return false;
  }
}

export function useReview(id: TaskId): ReviewView {
  return useSyncExternalStore(subscribe, () => views.get(id) ?? NONE);
}

/** The drafts of a task that are not sent, once the page has read them. */
export function usePendingCount(id: TaskId | undefined): number | undefined {
  return useSyncExternalStore(subscribe, () =>
    id === undefined ? undefined : views.get(id)?.review?.comments.length,
  );
}

/** Forgets every review, as logging out does. */
export function resetReviews(): void {
  views = new Map();
  publish();
}

// The device's choices. `angelia.review_layout` holds "unified" or "split",
// and `angelia.viewed.<task>` maps each path marked viewed to the digest of
// the diff it was marked on.

export type ReviewLayout = "unified" | "split";

const LAYOUT_KEY = "angelia.review_layout";
const viewedKey = (id: TaskId) => `angelia.viewed.${id}`;

function stored(key: string): unknown {
  try {
    const text = localStorage.getItem(key);
    return text === null ? undefined : JSON.parse(text);
  } catch {
    return undefined;
  }
}

let layout: ReviewLayout = stored(LAYOUT_KEY) === "split" ? "split" : "unified";

export function setReviewLayout(next: ReviewLayout): void {
  layout = next;
  localStorage.setItem(LAYOUT_KEY, JSON.stringify(next));
  publish();
}

export function useReviewLayout(): ReviewLayout {
  return useSyncExternalStore(subscribe, () => layout);
}

type Marks = Readonly<Record<string, string>>;
const marks = new Map<TaskId, Marks>();

function marksOf(id: TaskId): Marks {
  let held = marks.get(id);
  if (held === undefined) {
    const value = stored(viewedKey(id));
    held =
      typeof value === "object" && value !== null && !Array.isArray(value)
        ? Object.fromEntries(
            Object.entries(value).filter(
              (entry): entry is [string, string] =>
                typeof entry[1] === "string",
            ),
          )
        : {};
    marks.set(id, held);
  }
  return held;
}

/** The marks of viewed files of a task, by path and digest. */
export function useViewedMarks(id: TaskId): Marks {
  return useSyncExternalStore(subscribe, () => marksOf(id));
}

/** Whether a file is marked viewed on the diff it shows now. */
export function isViewed(held: Marks, change: WorkspaceFileChange): boolean {
  return held[change.path] === diffDigest(change);
}

export function setViewed(
  id: TaskId,
  change: WorkspaceFileChange,
  viewed: boolean,
): void {
  const next = { ...marksOf(id) };
  if (viewed) next[change.path] = diffDigest(change);
  else delete next[change.path];
  marks.set(id, next);
  localStorage.setItem(viewedKey(id), JSON.stringify(next));
  publish();
}
