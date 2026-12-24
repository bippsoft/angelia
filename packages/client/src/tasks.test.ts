import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Task, TaskState } from "@angelia/protocol";

import { mergeTasks, needsUser } from "./tasks.ts";

function task(
  id: string,
  revision: number,
  state: TaskState = "created",
): Task {
  return {
    id,
    daemon: "d-1",
    repository: "angelia",
    agent: "claude",
    state,
    revision,
    created_at: 1_000,
    updated_at: 1_000 + revision,
  };
}

describe("mergeTasks", () => {
  test("adds tasks it does not hold", () => {
    const merged = mergeTasks(new Map(), [task("a", 1), task("b", 1)]);
    assert.deepEqual([...merged.keys()], ["a", "b"]);
  });

  test("keeps the higher revision whichever order the copies arrive in", () => {
    const newer = task("a", 3, "running");
    const older = task("a", 2, "preparing");
    const first = mergeTasks(new Map(), [older, newer]);
    const second = mergeTasks(new Map(), [newer, older]);
    assert.equal(first.get("a"), newer);
    assert.equal(second.get("a"), newer);
  });

  test("returns the same map when nothing newer arrived", () => {
    const held = mergeTasks(new Map(), [task("a", 2)]);
    assert.equal(mergeTasks(held, [task("a", 2), task("a", 1)]), held);
    assert.notEqual(mergeTasks(held, [task("a", 3)]), held);
  });

  test("leaves the map it was given untouched", () => {
    const held = mergeTasks(new Map(), [task("a", 1)]);
    mergeTasks(held, [task("a", 2), task("b", 1)]);
    assert.equal(held.get("a")?.revision, 1);
    assert.equal(held.size, 1);
  });
});

test("needsUser covers waiting and review only", () => {
  const states: TaskState[] = [
    "created",
    "preparing",
    "running",
    "waiting",
    "review",
    "landing",
    "landed",
    "failed",
    "archived",
  ];
  assert.deepEqual(states.filter(needsUser), ["waiting", "review"]);
});
