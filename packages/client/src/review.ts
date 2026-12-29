// The review of a task's diff under ADR 0063, ADR 0075 and ADR 0088. The
// diff is read in pages against one tree, the drafts are saved whole under a
// revision, and a save refused as stale is merged from the drafts the daemon
// returns and tried again.
import type {
  DaemonId,
  Review,
  ReviewComment,
  TaskId,
  WorkspaceFileChange,
} from "@angelia/protocol";

import type { ProtocolClient } from "./client.ts";
import { errorCode, RpcError } from "./errors.ts";

/** Every page of a workspace diff, read against the tree of the first one. */
export interface ReviewDiff {
  base: string;
  tree: string;
  files: number;
  added: number;
  removed: number;
  changes: readonly WorkspaceFileChange[];
}

/** The most files one page of `workspace/diff` holds under ADR 0063. */
const PAGE_FILES = 200;

/**
 * Reads the diff of a task's workspace page by page. Each page after the
 * first names the tree of the first, so the pages describe one tree while
 * the agent keeps working.
 */
export async function readReviewDiff(
  client: Pick<ProtocolClient, "request">,
  task: TaskId,
  daemon: DaemonId,
): Promise<ReviewDiff> {
  const first = await client.request(
    "workspace/diff",
    { task, offset: 0, limit: PAGE_FILES },
    { daemon },
  );
  const changes = [...first.changes];
  let offset = first.next ?? undefined;
  while (offset !== undefined) {
    const page = await client.request(
      "workspace/diff",
      { task, tree: first.tree, offset, limit: PAGE_FILES },
      { daemon },
    );
    changes.push(...page.changes);
    const next: number | undefined = page.next ?? undefined;
    offset = next !== undefined && next > offset ? next : undefined;
  }
  return {
    base: first.base,
    tree: first.tree,
    files: first.files,
    added: first.added,
    removed: first.removed,
    changes,
  };
}

/** One change to the drafts, which a stale save applies again. */
export type ReviewEdit =
  | { kind: "add"; comment: ReviewComment }
  | { kind: "replace"; from: ReviewComment; to: ReviewComment }
  | { kind: "remove"; comment: ReviewComment };

/** The side a comment names, with `new` for a comment that leaves it out. */
export function sideOf(comment: ReviewComment): "old" | "new" {
  return comment.side ?? "new";
}

export function sameComment(a: ReviewComment, b: ReviewComment): boolean {
  return (
    a.path === b.path &&
    sideOf(a) === sideOf(b) &&
    a.start === b.start &&
    a.end === b.end &&
    a.text === b.text
  );
}

/**
 * The drafts after one edit. A replaced comment that another client removed
 * comes back at the end, and removing a comment that is gone changes nothing.
 */
export function applyEdit(
  comments: readonly ReviewComment[],
  edit: ReviewEdit,
): ReviewComment[] {
  const target =
    edit.kind === "add"
      ? undefined
      : edit.kind === "replace"
        ? edit.from
        : edit.comment;
  const at =
    target === undefined
      ? -1
      : comments.findIndex((comment) => sameComment(comment, target));
  const next = [...comments];
  if (edit.kind === "add") next.push(edit.comment);
  else if (edit.kind === "replace") {
    if (at === -1) next.push(edit.to);
    else next[at] = edit.to;
  } else if (at !== -1) next.splice(at, 1);
  return next;
}

/** Whether `data` is the `Review` that `REVIEW_STALE` carries. */
export function isReview(data: unknown): data is Review {
  if (typeof data !== "object" || data === null) return false;
  const { task, revision, comments } = data as Partial<Review>;
  return (
    typeof task === "string" &&
    typeof revision === "number" &&
    Array.isArray(comments)
  );
}

/** How many times a stale save is merged and sent again. */
const STALE_RETRIES = 3;

/**
 * Saves one edit to the drafts. A save refused as stale applies the edit to
 * the drafts the refusal carries and tries again, so a second client's
 * comments are kept.
 */
export async function saveReviewEdit(
  client: Pick<ProtocolClient, "request">,
  daemon: DaemonId,
  held: Review,
  edit: ReviewEdit,
): Promise<Review> {
  let review = held;
  for (let attempt = 0; ; attempt++) {
    try {
      return await client.request(
        "review/save",
        {
          task: review.task,
          revision: review.revision,
          comments: applyEdit(review.comments, edit),
        },
        { daemon },
      );
    } catch (error) {
      if (
        attempt >= STALE_RETRIES ||
        !(error instanceof RpcError) ||
        error.code !== errorCode.reviewStale ||
        !isReview(error.data)
      )
        throw error;
      review = error.data;
    }
  }
}

/** The lines a comment names, in the words of the prompt of ADR 0075. */
export function linesLabel(comment: ReviewComment): string {
  const removed = sideOf(comment) === "old" ? "removed " : "";
  return comment.start === comment.end
    ? `${removed}line ${comment.start}`
    : `${removed}lines ${comment.start} to ${comment.end}`;
}

/** The folder of a path, or the empty string at the workspace root. */
export function folderOf(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash === -1 ? "" : path.slice(0, slash);
}

/** The last segment of a path. */
export function fileName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/**
 * A short digest of what a file's diff shows, so a mark of viewed lapses
 * once the file changes. It is FNV-1a over 32 bits, which tells versions of
 * one file apart and is no defense against a crafted collision.
 */
export function diffDigest(change: WorkspaceFileChange): string {
  const text = [
    change.change,
    change.path,
    change.new_path ?? "",
    change.diff,
    change.omitted === true ? `${change.added}+${change.removed}` : "",
  ].join("\0");
  let hash = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0");
}
