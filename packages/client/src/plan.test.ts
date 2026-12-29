import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Item, Thread, TodoEntry } from "@angelia/protocol";

import { currentSteps, planOf } from "./plan.ts";

const step = (
  text: string,
  status: TodoEntry["status"],
  phase?: string,
): TodoEntry => ({ text, status, ...(phase === undefined ? {} : { phase }) });

const todos = (id: string, ...entries: TodoEntry[]): Item => ({
  id,
  status: "completed",
  content: { type: "todo_list", entries },
});

/** A thread of one turn per list of items. */
const thread = (...turns: Item[][]): Thread => ({
  id: "ta-1",
  turns: turns.map((items, at) => ({
    id: `tu-${at}`,
    status: "completed",
    items,
  })),
});

const shown = (plan: ReturnType<typeof planOf>) =>
  plan?.steps.map(({ text, status }) => `${text} ${status}`);

describe("planOf", () => {
  test("a thread without a todo list has no plan", () => {
    assert.equal(planOf(undefined), undefined);
    const message: Item = {
      id: "it-1",
      status: "completed",
      content: { type: "agent_message", text: "Hello." },
    };
    assert.equal(planOf(thread([message])), undefined);
  });

  test("the latest revision names the item and the steps", () => {
    const plan = planOf(
      thread(
        [
          todos(
            "it-1",
            step("Changelog", "in_progress"),
            step("Tag", "pending"),
          ),
        ],
        [
          todos(
            "it-2",
            step("Changelog", "completed"),
            step("Tag", "in_progress"),
          ),
        ],
      ),
    );
    assert.equal(plan?.item, "it-2");
    assert.deepEqual(shown(plan), ["Changelog completed", "Tag in_progress"]);
  });

  test("a step left out unfinished is abandoned after the step it followed", () => {
    const plan = planOf(
      thread([
        todos(
          "it-1",
          step("Read", "completed"),
          step("Patch", "in_progress"),
          step("Docs", "pending"),
          step("Test", "pending"),
        ),
        todos("it-2", step("Read", "completed"), step("Test", "in_progress")),
        todos("it-3", step("Test", "completed"), step("Ship", "pending")),
      ]),
    );
    assert.deepEqual(shown(plan), [
      "Read completed",
      "Patch abandoned",
      "Docs abandoned",
      "Test completed",
      "Ship pending",
    ]);
  });

  test("a step that returns takes its place in the latest revision", () => {
    const plan = planOf(
      thread([
        todos("it-1", step("A", "pending"), step("B", "pending")),
        todos("it-2", step("A", "pending")),
        todos("it-3", step("B", "in_progress"), step("A", "pending")),
      ]),
    );
    assert.deepEqual(shown(plan), ["B in_progress", "A pending"]);
  });

  test("steps of the same text stay apart", () => {
    const plan = planOf(
      thread([todos("it-1", step("Run", "completed"), step("Run", "pending"))]),
    );
    assert.deepEqual(shown(plan), ["Run completed", "Run pending"]);
  });

  test("phases group the steps in the order they first appear", () => {
    const plan = planOf(
      thread([
        {
          id: "it-1",
          status: "completed",
          content: {
            type: "todo_list",
            entries: [
              step("Read", "completed", "explore"),
              step("Patch", "in_progress", "implement"),
              step("Find", "completed", "explore"),
              step("Note", "pending"),
            ],
            explanation: "The tests come later.",
          },
        },
      ]),
    );
    assert.deepEqual(
      plan?.phases.map((phase) => [
        phase.name,
        phase.steps.map((held) => held.text),
      ]),
      [
        ["explore", ["Read", "Find"]],
        ["implement", ["Patch"]],
        [undefined, ["Note"]],
      ],
    );
    assert.equal(plan?.explanation, "The tests come later.");
  });
});

describe("currentSteps", () => {
  const current = (...entries: TodoEntry[]) => {
    const plan = planOf(thread([todos("it-1", ...entries)]));
    assert.ok(plan);
    return currentSteps(plan).map((held) => held.text);
  };

  test("the steps in progress come first", () => {
    assert.deepEqual(
      current(
        step("A", "completed"),
        step("B", "in_progress"),
        step("C", "pending"),
        step("D", "in_progress"),
      ),
      ["B", "D"],
    );
  });

  test("without one, the first pending step", () => {
    assert.deepEqual(
      current(
        step("A", "completed"),
        step("B", "pending"),
        step("C", "pending"),
      ),
      ["B"],
    );
  });

  test("a finished plan shows its last step", () => {
    assert.deepEqual(current(step("A", "completed"), step("B", "completed")), [
      "B",
    ]);
  });
});
