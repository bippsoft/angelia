import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Item, Thread } from "@angelia/protocol";

import { applyThreadEvent } from "./thread.ts";

const message = (id: string, text: string): Item => ({
  id,
  status: "in_progress",
  content: { type: "agent_message", text },
});

const call: Item = {
  id: "it-2",
  status: "in_progress",
  content: {
    type: "tool_call",
    kind: "execute",
    name: "Bash",
    title: "ls",
    input: null,
  },
};

function started(): Thread {
  return applyThreadEvent(
    { id: "ta-1" },
    {
      method: "turn/started",
      params: { turn: { id: "tu-1", status: "in_progress" } },
    },
  );
}

describe("applyThreadEvent", () => {
  test("a started turn joins the thread with no items", () => {
    assert.deepEqual(started().turns, [
      { id: "tu-1", status: "in_progress", items: [] },
    ]);
  });

  test("a completed turn keeps the items the thread holds", () => {
    let thread = applyThreadEvent(started(), {
      method: "item/started",
      params: { turn: "tu-1", item: message("it-1", "Hi") },
    });
    thread = applyThreadEvent(thread, {
      method: "turn/completed",
      params: { turn: { id: "tu-1", status: "failed", error: "boom" } },
    });
    const [turn] = thread.turns ?? [];
    assert.equal(turn?.status, "failed");
    assert.equal(turn?.error, "boom");
    assert.deepEqual(turn?.items, [message("it-1", "Hi")]);
  });

  test("an updated item replaces the item with its id in place", () => {
    let thread = applyThreadEvent(started(), {
      method: "item/started",
      params: { turn: "tu-1", item: message("it-1", "Hi") },
    });
    thread = applyThreadEvent(thread, {
      method: "item/started",
      params: { turn: "tu-1", item: call },
    });
    const done: Item = { ...message("it-1", "Hi there"), status: "completed" };
    thread = applyThreadEvent(thread, {
      method: "item/updated",
      params: { turn: "tu-1", item: done },
    });
    assert.deepEqual(thread.turns?.[0]?.items, [done, call]);
  });

  test("an item of a turn the thread lacks starts that turn", () => {
    const thread = applyThreadEvent(
      { id: "ta-1" },
      { method: "item/started", params: { turn: "tu-4", item: call } },
    );
    assert.deepEqual(thread.turns, [
      { id: "tu-4", status: "in_progress", items: [call] },
    ]);
  });

  test("a delta extends message text and tool output", () => {
    let thread = applyThreadEvent(started(), {
      method: "item/started",
      params: { turn: "tu-1", item: message("it-1", "It is ") },
    });
    thread = applyThreadEvent(thread, {
      method: "item/started",
      params: { turn: "tu-1", item: call },
    });
    for (const [item, text] of [
      ["it-1", "a demo"],
      ["it-2", "README.md\n"],
      ["it-2", "src"],
    ] as const)
      thread = applyThreadEvent(thread, {
        method: "item/delta",
        params: { turn: "tu-1", item, text },
      });
    const [first, second] = thread.turns?.[0]?.items ?? [];
    assert.deepEqual(first?.content, {
      type: "agent_message",
      text: "It is a demo",
    });
    assert.equal(
      second?.content.type === "tool_call" && second.content.output,
      "README.md\nsrc",
    );
  });

  test("a delta for an unknown item or turn returns the same thread", () => {
    const thread = started();
    for (const params of [
      { turn: "tu-1", item: "it-9", text: "x" },
      { turn: "tu-9", item: "it-1", text: "x" },
    ])
      assert.equal(
        applyThreadEvent(thread, { method: "item/delta", params }),
        thread,
      );
  });

  test("leaves the thread it was given untouched", () => {
    const thread = started();
    applyThreadEvent(thread, {
      method: "item/started",
      params: { turn: "tu-1", item: call },
    });
    assert.deepEqual(thread.turns?.[0]?.items, []);
  });
});
