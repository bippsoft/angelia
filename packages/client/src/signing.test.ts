import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type {
  SigningRequestParams,
  WorkspaceDiff,
  WorkspaceDiffParams,
} from "@angelia/protocol";

import {
  formatPersonTime,
  parsePayload,
  PayloadError,
  readLandingDiff,
  reviewSigningRequest,
  signingFields,
  type SigningRouting,
  userIdsHoldEmail,
} from "./signing.ts";

const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const PARENT = "a".repeat(40);
const NONCE = "0123456789abcdef0123456789abcdef";
const ADA = "Ada Lovelace <ada@example.org> 1767000000 +0100";

/** A payload as `git cat-file commit` prints one that `git commit-tree` wrote. */
function payload({
  tree = TREE,
  parents = [PARENT],
  author = ADA,
  committer = ADA,
  extra = "",
  message = "Add search.\n\nKeep the higher revision.\n",
} = {}): string {
  const lines = [
    `tree ${tree}`,
    ...parents.map((parent) => `parent ${parent}`),
    `author ${author}`,
    `committer ${committer}`,
  ];
  return `${lines.join("\n")}\n${extra}\n${message}`;
}

function request(
  extra: Partial<SigningRequestParams> = {},
  binding: Partial<SigningRequestParams["binding"]> = {},
): SigningRequestParams {
  return {
    binding: {
      nonce: NONCE,
      tenant: "default",
      repository: "re-angelia",
      task: "ta-1",
      target: "refs/heads/main",
      parent: PARENT,
      ...binding,
    },
    header: "gpgsig",
    payload: payload(),
    committer: {
      name: "Ada Lovelace",
      email: "ada@example.org",
      seconds: 1767000000,
      offset: 3600,
    },
    ...extra,
  };
}

const ROUTING: SigningRouting = {
  tenant: "default",
  request: NONCE,
  daemon: "d-1",
};

describe("payload parsing", () => {
  test("a payload yields the fields git wrote and the message byte for byte", () => {
    const commit = parsePayload(payload());
    assert.deepEqual(commit, {
      tree: TREE,
      parents: [PARENT],
      author: {
        name: "Ada Lovelace",
        email: "ada@example.org",
        seconds: 1767000000,
        offset: 3600,
      },
      committer: {
        name: "Ada Lovelace",
        email: "ada@example.org",
        seconds: 1767000000,
        offset: 3600,
      },
      extraHeaders: [],
      message: "Add search.\n\nKeep the higher revision.\n",
    });
  });

  test("a time reads in the person's own zone", () => {
    const west = parsePayload(
      payload({ committer: "Grace <g@example.org> 1767000000 -0530" }),
    ).committer;
    assert.equal(west.offset, -19800);
    assert.equal(formatPersonTime(west), "2025-12-29 03:50:00 -0530");
    assert.equal(
      formatPersonTime(parsePayload(payload()).author),
      "2025-12-29 10:20:00 +0100",
    );
  });

  test("headers after the committer are kept by name", () => {
    const signed = payload({
      extra:
        "gpgsig -----BEGIN PGP SIGNATURE-----\n \n -----END PGP SIGNATURE-----\n",
    });
    assert.deepEqual(parsePayload(signed).extraHeaders, ["gpgsig"]);
  });

  test("a payload git would read differently does not parse", () => {
    for (const [text, reason] of [
      [payload({ message: "m\n" }).replace("\n\n", "\n"), /no blank line/],
      [payload({ tree: "abc" }), /tree `abc` is not a full object id/],
      [payload().replace(`tree ${TREE}\n`, ""), /no `tree` header/],
      [payload({ author: "Ada <ada@example.org> soon +0100" }), /author line/],
      [payload({ author: "Ada <a<b@example.org> 1 +0000" }), /author line/],
      [
        `tree ${TREE}\nauthor ${ADA}\nparent ${PARENT}\ncommitter ${ADA}\n\nm`,
        /no `committer` header after `author`/,
      ],
      [payload({ extra: " continued\n" }), /continues the `committer` header/],
    ] as const)
      assert.throws(
        () => parsePayload(text),
        (error) => error instanceof PayloadError && reason.test(error.message),
        String(reason),
      );
  });
});

describe("signing review", () => {
  test("a request whose payload matches its binding has nothing blocking it", () => {
    const review = reviewSigningRequest(request(), ROUTING);
    assert.deepEqual(review.problems, []);
    assert.equal(review.daemon, "d-1");
    assert.deepEqual(
      signingFields(review).map(({ label, value, from }) => [
        label,
        value,
        from,
      ]),
      [
        ["Repository", "re-angelia", "binding"],
        ["Task", "ta-1", "binding"],
        ["Target", "refs/heads/main", "binding"],
        ["Parent", PARENT, "payload"],
        ["Tree", TREE, "payload"],
        [
          "Author",
          "Ada Lovelace <ada@example.org> · 2025-12-29 10:20:00 +0100",
          "payload",
        ],
        [
          "Committer",
          "Ada Lovelace <ada@example.org> · 2025-12-29 10:20:00 +0100",
          "payload",
        ],
      ],
    );
  });

  test("a payload whose parent differs from the binding is blocked", () => {
    const other = "b".repeat(40);
    const review = reviewSigningRequest(
      request({ payload: payload({ parents: [other] }) }),
      ROUTING,
    );
    assert.deepEqual(review.problems, [
      `The payload's parent ${other} differs from the binding's parent ${PARENT}.`,
    ]);
    // The screen still shows what the payload says.
    assert.equal(signingFields(review)[3]?.value, other);
  });

  test("a payload whose committer differs from the request's is blocked", () => {
    const review = reviewSigningRequest(
      request({
        payload: payload({
          committer: "Grace <g@example.org> 1767000000 +0100",
        }),
      }),
      ROUTING,
    );
    assert.deepEqual(review.problems, [
      "The request names the committer Ada Lovelace <ada@example.org>, and the payload writes Grace <g@example.org>.",
    ]);
  });

  test("each difference between the binding, the routing and the payload is named", () => {
    const blocked = (
      params: SigningRequestParams,
      routing: SigningRouting = ROUTING,
    ) => reviewSigningRequest(params, routing).problems;

    assert.match(
      blocked(request(), { ...ROUTING, request: "f".repeat(32) }).join(),
      /routing does not name the nonce/,
    );
    assert.match(
      blocked(request(), { ...ROUTING, tenant: "other" }).join(),
      /binding names tenant default, and the request came in tenant other/,
    );
    assert.match(
      blocked(request({}, { nonce: "N" }), { ...ROUTING, request: "N" }).join(),
      /nonce is not 32 lowercase/,
    );
    for (const target of [
      "refs/tags/v1",
      "main",
      "refs/heads/a..b",
      "refs/heads/x.lock",
      "refs/heads/.hidden",
      "refs/heads/a b",
    ])
      assert.match(
        blocked(request({}, { target })).join(),
        /is not a branch under refs\/heads\//,
        target,
      );
    assert.deepEqual(blocked(request({ header: "gpgsig-sha256" })), [
      `The binding's parent ${PARENT} is not a full object id for a gpgsig-sha256 repository.`,
      "The payload's tree is not an object id of a gpgsig-sha256 repository.",
    ]);
    assert.match(
      blocked(
        request({ payload: payload({ parents: [PARENT, PARENT] }) }),
      ).join(),
      /has 2 parents/,
    );
    assert.match(
      blocked(
        request({ payload: payload({ extra: "encoding latin1\n" }) }),
      ).join(),
      /headers the daemon never writes: encoding/,
    );
    assert.match(
      blocked(
        request({ payload: payload({ message: "Fix \u202egnihton\n" }) }),
      ).join(),
      /bidirectional control characters/,
    );
  });

  test("a payload that does not parse shows only the binding", () => {
    const review = reviewSigningRequest(
      request({ payload: "tree x" }),
      ROUTING,
    );
    assert.equal(review.commit, undefined);
    assert.deepEqual(review.problems, [
      "The payload does not parse, since the payload has no blank line before its message.",
    ]);
    assert.deepEqual(
      signingFields(review).map(({ label }) => label),
      ["Repository", "Task", "Target"],
    );
  });
});

describe("landing diff", () => {
  function page(extra: Partial<WorkspaceDiff>): WorkspaceDiff {
    return {
      task: "ta-1",
      base: PARENT,
      tree: TREE,
      files: 3,
      added: 4,
      removed: 1,
      changes: [],
      ...extra,
    };
  }

  function file(path: string) {
    return {
      path,
      change: "update" as const,
      diff: "@@ -1 +1 @@\n-a\n+b\n",
      added: 1,
      removed: 1,
    };
  }

  function daemon(pages: WorkspaceDiff[]) {
    const calls: [string, WorkspaceDiffParams, unknown][] = [];
    const client = {
      request: (
        method: string,
        params: WorkspaceDiffParams,
        target: unknown,
      ) => {
        calls.push([method, params, target]);
        return Promise.resolve(pages.shift());
      },
    } as unknown as Parameters<typeof readLandingDiff>[0];
    return { client, calls };
  }

  test("every page is read against the tree the payload lands", async () => {
    const { client, calls } = daemon([
      page({ changes: [file("a"), file("b")], next: 2 }),
      page({ changes: [file("c")] }),
    ]);
    const diff = await readLandingDiff(
      client,
      reviewSigningRequest(request(), ROUTING),
    );
    assert.deepEqual(
      calls.map(([method, params, target]) => [
        method,
        params.offset,
        params.tree,
        target,
      ]),
      [
        ["workspace/diff", 0, TREE, { daemon: "d-1" }],
        ["workspace/diff", 2, TREE, { daemon: "d-1" }],
      ],
    );
    assert.deepEqual(
      diff.changes.map((change) => change.path),
      ["a", "b", "c"],
    );
    assert.deepEqual(diff.problems, []);
    assert.equal(diff.base, PARENT);
  });

  test("a diff of another tree or with missing files blocks signing", async () => {
    const { client } = daemon([
      page({ tree: "c".repeat(40), changes: [file("a")] }),
    ]);
    const diff = await readLandingDiff(
      client,
      reviewSigningRequest(request(), ROUTING),
    );
    assert.deepEqual(diff.problems, [
      `The daemon's diff compares tree ${"c".repeat(40)} of task ta-1, and the payload lands tree ${TREE} of task ta-1.`,
      "The daemon counted 3 changed files and sent 1.",
    ]);
  });
});

describe("userIdsHoldEmail", () => {
  test("compares the email of each user ID without ASCII case", () => {
    const ids = ["Ada <Ada@Example.org>", "ada@work.example"];
    assert.equal(userIdsHoldEmail(ids, "ada@example.org"), true);
    assert.equal(userIdsHoldEmail(ids, "ADA@WORK.EXAMPLE"), true);
    assert.equal(userIdsHoldEmail(ids, "ada@other.example"), false);
    assert.equal(userIdsHoldEmail(["Ada <a@x> <b@y>"], "b@y"), true);
    assert.equal(userIdsHoldEmail(["Ada <a@x> <b@y>"], "a@x"), false);
    assert.equal(userIdsHoldEmail([], "ada@example.org"), false);
  });
});
