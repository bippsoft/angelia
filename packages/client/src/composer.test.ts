import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Task, Thread, Turn, Usage } from "@angelia/protocol";

import {
  composerBlocked,
  formatCost,
  mergeHistory,
  promptsOf,
  rememberPrompt,
  searchPrompts,
  threadStatus,
  turnParams,
  usageLabel,
} from "./composer.ts";

const usage = (extra: Partial<Usage>): Usage => ({
  input_tokens: 10,
  output_tokens: 5,
  ...extra,
});

const thread = (...turns: Turn[]): Thread => ({ id: "ta-1", turns });

const task = (state: Task["state"]): Task => ({
  id: "ta-1",
  agent: "codex",
  daemon: "da-1",
  repository: "re-1",
  state,
  revision: 1,
  created_at: 0,
  updated_at: 0,
});

describe("threadStatus", () => {
  test("a thread not yet read has no status", () => {
    assert.deepEqual(threadStatus(undefined), {
      model: undefined,
      running: undefined,
      context: undefined,
      cost: undefined,
    });
  });

  test("the latest model, context and running turn win, and costs add up", () => {
    const status = threadStatus(
      thread(
        {
          id: "tu-1",
          status: "completed",
          model: "gpt-5.2",
          usage: usage({
            context_tokens: 1000,
            context_window: 4000,
            cost_usd: 0.25,
          }),
        },
        {
          id: "tu-2",
          status: "completed",
          model: "gpt-5.2-codex",
          usage: usage({
            context_tokens: 1530,
            context_window: 4000,
            cost_usd: 0.17,
          }),
        },
        { id: "tu-3", status: "in_progress" },
      ),
    );
    assert.equal(status.model, "gpt-5.2-codex");
    assert.equal(status.running, "tu-3");
    assert.equal(status.context, 38);
    assert.ok(Math.abs((status.cost ?? 0) - 0.42) < 1e-9);
  });

  test("a turn without context numbers keeps the last known share", () => {
    const status = threadStatus(
      thread(
        {
          id: "tu-1",
          status: "completed",
          usage: usage({ context_tokens: 50, context_window: 100 }),
        },
        { id: "tu-2", status: "completed", usage: usage({ cost_usd: 0.01 }) },
      ),
    );
    assert.equal(status.context, 50);
    assert.equal(status.cost, 0.01);
  });

  test("the thread's model applies until a turn names one", () => {
    const status = threadStatus({
      id: "ta-1",
      model: "claude-opus",
      turns: [{ id: "tu-1", status: "failed" }],
    });
    assert.equal(status.model, "claude-opus");
    assert.equal(status.running, undefined);
    assert.equal(status.context, undefined);
    assert.equal(status.cost, undefined);
  });
});

test("formatCost rounds to cents and marks a cost below one", () => {
  assert.equal(formatCost(0.4199), "$0.42");
  assert.equal(formatCost(0), "$0.00");
  assert.equal(formatCost(0.001), "<$0.01");
  assert.equal(formatCost(12.5), "$12.50");
});

test("usageLabel names what the agent reported", () => {
  const none = threadStatus(undefined);
  assert.equal(usageLabel(none), undefined);
  assert.equal(
    usageLabel({ ...none, context: 38, cost: 0.42 }),
    "Context 38% · $0.42",
  );
  assert.equal(usageLabel({ ...none, cost: 0.0016 }), "<$0.01");
  assert.equal(usageLabel({ ...none, context: 7 }), "Context 7%");
});

test("every turn names the task's agent", () => {
  assert.deepEqual(turnParams(task("review"), "Go on."), {
    text: "Go on.",
    agent: "codex",
  });
  assert.deepEqual(
    turnParams(task("review"), "Go on.", { thinking: "high", mode: "plan" }),
    { text: "Go on.", agent: "codex", thinking: "high", mode: "plan" },
  );
});

test("only a task with a running agent takes prompts", () => {
  for (const state of ["running", "waiting", "review"] as const)
    assert.equal(composerBlocked(task(state)), undefined);
  for (const state of ["created", "preparing"] as const)
    assert.match(composerBlocked(task(state)) ?? "", /once the agent starts/);
  for (const state of ["landing", "landed", "failed", "archived"] as const)
    assert.match(composerBlocked(task(state)) ?? "", /no more prompts/);
});

describe("prompt history", () => {
  test("the user's prompts of a thread come newest first", () => {
    const prompts = promptsOf(
      thread(
        {
          id: "tu-1",
          status: "completed",
          items: [
            {
              id: "it-1",
              status: "completed",
              content: { type: "user_message", text: "First." },
            },
            {
              id: "it-2",
              status: "completed",
              content: { type: "agent_message", text: "Done." },
            },
          ],
        },
        {
          id: "tu-2",
          status: "completed",
          items: [
            {
              id: "it-3",
              status: "completed",
              content: { type: "user_message", text: "Second." },
            },
          ],
        },
      ),
    );
    assert.deepEqual(prompts, ["Second.", "First."]);
  });

  test("merging keeps the first place of a repeat and drops blanks", () => {
    assert.deepEqual(mergeHistory(["b", "a", " "], ["c", "a", "b"]), [
      "b",
      "a",
      "c",
    ]);
  });

  test("remembering moves a prompt to the front and keeps the limit", () => {
    assert.deepEqual(rememberPrompt(["a", "b", "c"], "b"), ["b", "a", "c"]);
    assert.deepEqual(rememberPrompt(["a", "b", "c"], "d", 3), ["d", "a", "b"]);
  });

  test("a search needs every word, in any case and order", () => {
    const history = ["Run the sidebar tests", "Fix the sidebar", "Run lint"];
    assert.deepEqual(searchPrompts(history, "sidebar RUN"), [
      "Run the sidebar tests",
    ]);
    assert.deepEqual(searchPrompts(history, "  "), history);
    assert.deepEqual(searchPrompts(history, "deploy"), []);
  });
});
