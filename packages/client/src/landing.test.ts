import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  commitPerson,
  identityProblems,
  isLandingTarget,
  landingParams,
  readLandingTarget,
} from "./landing.ts";

const ADA = { name: "Ada Lovelace", email: "ada@example.org" };
const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const PARENT = "a".repeat(40);

describe("identityProblems", () => {
  test("a name and an address pass", () => {
    assert.deepEqual(identityProblems(ADA, "committer"), []);
  });

  test("an empty name and an email without an address are refused", () => {
    assert.deepEqual(identityProblems({ name: " ", email: "ada" }, "author"), [
      "The author needs a name.",
      "The author's email is not an address such as ada@example.org.",
    ]);
  });

  test("a name that would end the header early is refused", () => {
    assert.deepEqual(
      identityProblems({ name: "Ada <x>", email: ADA.email }, "committer"),
      ["The committer's name holds <, > or a control character."],
    );
    assert.equal(
      identityProblems({ name: "Ada\nLovelace", email: ADA.email }, "committer")
        .length,
      1,
    );
    assert.equal(
      identityProblems({ name: "Ada", email: "<ada@example.org>" }, "author")
        .length,
      1,
    );
  });
});

describe("commitPerson", () => {
  test("the moment is whole seconds with the device's offset east of UTC", () => {
    const at = new Date(1_767_000_000_500);
    const person = commitPerson({ name: " Ada ", email: " a@b.c " }, at);
    assert.equal(person.name, "Ada");
    assert.equal(person.email, "a@b.c");
    assert.equal(person.seconds, 1_767_000_000);
    assert.equal(person.offset, -at.getTimezoneOffset() * 60);
  });
});

describe("isLandingTarget", () => {
  test("only a full branch ref is a target", () => {
    assert.equal(isLandingTarget("refs/heads/main"), true);
    assert.equal(isLandingTarget("refs/heads/release/1"), true);
    assert.equal(isLandingTarget("main"), false);
    assert.equal(isLandingTarget("refs/tags/v1"), false);
    assert.equal(isLandingTarget("refs/heads/a..b"), false);
  });
});

describe("readLandingTarget", () => {
  test("a target is sent only when one is named", async () => {
    const calls: unknown[][] = [];
    const client = {
      request: (...args: unknown[]) => {
        calls.push(args);
        return Promise.resolve({ target: "refs/heads/main", parent: PARENT });
      },
    } as unknown as Parameters<typeof readLandingTarget>[0];
    await readLandingTarget(client, "ta-1", "d-1");
    await readLandingTarget(client, "ta-1", "d-1", "refs/heads/dev");
    assert.deepEqual(calls, [
      ["landing/target", { task: "ta-1" }, { daemon: "d-1" }],
      [
        "landing/target",
        { task: "ta-1", target: "refs/heads/dev" },
        { daemon: "d-1" },
      ],
    ]);
  });
});

describe("landingParams", () => {
  test("the draft is sent as read, with one newline after the message", () => {
    const at = new Date(1_767_000_000_000);
    const params = landingParams({
      task: "ta-1",
      tree: TREE,
      target: { target: "refs/heads/main", parent: PARENT },
      author: { name: "Grace", email: "grace@example.org" },
      committer: ADA,
      message: "Add search.\n\nKeep the higher revision.\n\n",
      at,
    });
    const offset = -at.getTimezoneOffset() * 60;
    assert.deepEqual(params, {
      task: "ta-1",
      tree: TREE,
      target: "refs/heads/main",
      parent: PARENT,
      author: {
        name: "Grace",
        email: "grace@example.org",
        seconds: 1_767_000_000,
        offset,
      },
      committer: { ...ADA, seconds: 1_767_000_000, offset },
      message: "Add search.\n\nKeep the higher revision.\n",
    });
  });
});
