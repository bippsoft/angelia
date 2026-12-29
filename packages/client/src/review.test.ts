import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type {
  Review,
  ReviewComment,
  WorkspaceDiff,
  WorkspaceFileChange,
} from "@angelia/protocol";

import { errorCode, RpcError } from "./errors.ts";
import {
  applyEdit,
  diffDigest,
  linesLabel,
  readReviewDiff,
  saveReviewEdit,
} from "./review.ts";

const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

const comment = (
  text: string,
  start = 1,
  side?: ReviewComment["side"],
): ReviewComment => ({
  path: "src/a.ts",
  start,
  end: start,
  text,
  ...(side === undefined ? {} : { side }),
});

const file = (path: string, diff = "@@ -1 +1 @@\n-a\n+b\n") =>
  ({
    path,
    change: "update",
    diff,
    added: 1,
    removed: 1,
  }) satisfies WorkspaceFileChange;

type Call = [string, Record<string, unknown>, unknown];

/** A client whose answers come from `answer`, recording every request. */
function fake(
  answer: (method: string, params: Record<string, unknown>) => unknown,
) {
  const calls: Call[] = [];
  const client = {
    request: (
      method: string,
      params: Record<string, unknown>,
      target: unknown,
    ) => {
      calls.push([method, params, target]);
      try {
        return Promise.resolve(answer(method, params));
      } catch (error) {
        return Promise.reject(error as Error);
      }
    },
  } as unknown as Parameters<typeof readReviewDiff>[0];
  return { client, calls };
}

describe("readReviewDiff", () => {
  test("later pages name the tree of the first", async () => {
    const pages: WorkspaceDiff[] = [
      {
        task: "ta-1",
        base: "b".repeat(40),
        tree: TREE,
        files: 3,
        added: 3,
        removed: 3,
        changes: [file("a"), file("b")],
        next: 2,
      },
      {
        task: "ta-1",
        base: "b".repeat(40),
        tree: TREE,
        files: 3,
        added: 3,
        removed: 3,
        changes: [file("c")],
      },
    ];
    const { client, calls } = fake(() => pages.shift());
    const diff = await readReviewDiff(client, "ta-1", "d-1");
    assert.deepEqual(
      calls.map(([, params, target]) => [params.offset, params.tree, target]),
      [
        [0, undefined, { daemon: "d-1" }],
        [2, TREE, { daemon: "d-1" }],
      ],
    );
    assert.deepEqual(
      diff.changes.map((change) => change.path),
      ["a", "b", "c"],
    );
    assert.equal(diff.tree, TREE);
  });
});

describe("applyEdit", () => {
  const one = comment("one");
  const two = comment("two", 2);

  test("adds at the end and replaces in place", () => {
    assert.deepEqual(applyEdit([one], { kind: "add", comment: two }), [
      one,
      two,
    ]);
    const edited = comment("one, edited");
    assert.deepEqual(
      applyEdit([one, two], { kind: "replace", from: one, to: edited }),
      [edited, two],
    );
  });

  test("a replaced comment that is gone comes back, and a removed one stays gone", () => {
    const edited = comment("one, edited");
    assert.deepEqual(
      applyEdit([two], { kind: "replace", from: one, to: edited }),
      [two, edited],
    );
    assert.deepEqual(applyEdit([two], { kind: "remove", comment: one }), [two]);
  });

  test("a missing side matches `new`", () => {
    assert.deepEqual(
      applyEdit([one], { kind: "remove", comment: comment("one", 1, "new") }),
      [],
    );
  });
});

describe("saveReviewEdit", () => {
  test("a stale save merges the daemon's drafts and saves again", async () => {
    const theirs = comment("from the other client", 5);
    const current: Review = { task: "ta-1", revision: 4, comments: [theirs] };
    const mine = comment("mine");
    const { client, calls } = fake((_method, params) => {
      if (params.revision !== 4)
        throw new RpcError("review/save", {
          code: errorCode.reviewStale,
          message: "stale",
          data: current,
        });
      return { task: "ta-1", revision: 5, comments: params.comments };
    });
    const saved = await saveReviewEdit(
      client,
      "d-1",
      { task: "ta-1", revision: 3, comments: [] },
      { kind: "add", comment: mine },
    );
    assert.deepEqual(
      calls.map(([, params]) => [params.revision, params.comments]),
      [
        [3, [mine]],
        [4, [theirs, mine]],
      ],
    );
    assert.deepEqual(saved, {
      task: "ta-1",
      revision: 5,
      comments: [theirs, mine],
    });
  });

  test("another refusal reaches the caller", async () => {
    const { client } = fake(() => {
      throw new RpcError("review/save", {
        code: errorCode.invalidParams,
        message: "text is only whitespace",
      });
    });
    await assert.rejects(
      saveReviewEdit(
        client,
        "d-1",
        { task: "ta-1", revision: 0, comments: [] },
        { kind: "add", comment: comment(" ") },
      ),
      /only whitespace/,
    );
  });
});

test("linesLabel names the side and the range", () => {
  assert.equal(linesLabel(comment("x", 4)), "line 4");
  assert.equal(linesLabel({ ...comment("x", 4), end: 6 }), "lines 4 to 6");
  assert.equal(linesLabel(comment("x", 4, "old")), "removed line 4");
});

test("diffDigest changes with the diff and holds for the same one", () => {
  assert.equal(diffDigest(file("a")), diffDigest(file("a")));
  assert.notEqual(
    diffDigest(file("a")),
    diffDigest(file("a", "@@ -1 +1 @@\n-a\n+c\n")),
  );
  assert.match(diffDigest(file("a")), /^[0-9a-f]{8}$/);
});
