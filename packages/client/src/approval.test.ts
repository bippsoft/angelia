import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type {
  ApprovalPrompt,
  ApprovalScope,
  Question,
  RuleTarget,
} from "@angelia/protocol";

import {
  answerOption,
  answersOf,
  describeScope,
  draftOf,
  nextScope,
  ONCE,
  otherOptions,
  pick,
  scopeOf,
  scopeTargets,
  selectionOf,
  takesText,
} from "./approval.ts";

const file: RuleTarget = { type: "file", tool: "Write", path: "notes.md" };
const directory: RuleTarget = { type: "directory", tool: "Write", path: "." };

/** A prompt offering the scopes the daemon offers for a call on one file. */
const prompt = (scopes?: ApprovalScope[]): ApprovalPrompt => ({
  call: "it-1",
  tool: "Write",
  title: "notes.md",
  options: [
    { id: "allow", label: "Allow", kind: "allow_once" },
    { id: "deny", label: "Deny", kind: "reject_once" },
    { id: "stop", label: "Deny and stop", kind: "reject_once" },
  ],
  scopes: scopes ?? [
    { type: "once" },
    { type: "task", target: file },
    { type: "task", target: directory },
    { type: "repository", target: file },
    { type: "repository", target: directory },
  ],
});

describe("scopes", () => {
  test("each target holds its task and repository scope", () => {
    const targets = scopeTargets(prompt());
    assert.deepEqual(
      targets.map((target) => [
        target.target,
        target.task?.type,
        target.repository?.type,
      ]),
      [
        [file, "task", "repository"],
        [directory, "task", "repository"],
      ],
    );
  });

  test("a selection names an offered scope, and Remember widens it", () => {
    const offered = prompt();
    const [first] = scopeTargets(offered);
    assert.deepEqual(scopeOf(offered, ONCE), { type: "once" });
    assert.deepEqual(
      scopeOf(offered, { target: first?.key, remember: false }),
      { type: "task", target: file },
    );
    const remembered = scopeOf(offered, { target: first?.key, remember: true });
    assert.deepEqual(remembered, { type: "repository", target: file });
    assert.ok(offered.scopes.includes(remembered));
    assert.deepEqual(selectionOf(remembered), {
      target: first?.key,
      remember: true,
    });
  });

  test("a scope the request does not offer falls back", () => {
    const taskOnly = prompt([{ type: "once" }, { type: "task", target: file }]);
    const [only] = scopeTargets(taskOnly);
    assert.deepEqual(scopeOf(taskOnly, { target: only?.key, remember: true }), {
      type: "task",
      target: file,
    });
    assert.deepEqual(scopeOf(taskOnly, { target: "gone", remember: false }), {
      type: "once",
    });
  });

  test("the next scope steps through every offered scope and back", () => {
    const offered = prompt();
    const seen: ApprovalScope[] = [];
    let selection = ONCE;
    for (let step = 0; step < 6; step++) {
      selection = nextScope(offered, selection);
      seen.push(scopeOf(offered, selection));
    }
    assert.deepEqual(
      seen.map((scope) =>
        scope.type === "once" ? "once" : `${scope.type} ${scope.target.type}`,
      ),
      [
        "task file",
        "task directory",
        "repository file",
        "repository directory",
        "once",
        "task file",
      ],
    );
  });

  test("a scope reads as what it covers", () => {
    assert.equal(describeScope({ type: "once" }), "Applies to this call only.");
    assert.equal(
      describeScope({ type: "task", target: file }),
      "Saved as a rule for this file notes.md until this task ends.",
    );
    assert.equal(
      describeScope({ type: "repository", target: directory }),
      "Saved as a rule for this directory the workspace in every task of yours in this repository.",
    );
  });
});

describe("options", () => {
  test("Approve and Deny take the vendor's plain options", () => {
    const offered = prompt();
    assert.equal(answerOption(offered, "allow")?.id, "allow");
    assert.equal(answerOption(offered, "reject")?.id, "deny");
    assert.deepEqual(
      otherOptions(offered).map((option) => option.id),
      ["stop"],
    );
  });

  test("without a plain option the first of the effect answers", () => {
    const offered: ApprovalPrompt = {
      ...prompt(),
      options: [
        { id: "always", label: "Always", kind: "allow_always" },
        { id: "never", label: "Never", kind: "reject_always" },
      ],
    };
    assert.equal(answerOption(offered, "allow")?.id, "always");
    assert.equal(answerOption(offered, "reject")?.id, "never");
    assert.deepEqual(otherOptions(offered), []);
  });
});

const single: Question = {
  id: "q1",
  text: "Which database should the service use?",
  choices: [
    { id: "c1", label: "SQLite" },
    { id: "c2", label: "Postgres" },
  ],
  recommended: ["c2", "c1"],
  free_text: true,
};

const multiple: Question = {
  id: "q2",
  text: "Which checks should run?",
  choices: [
    { id: "lint", label: "Lint" },
    { id: "test", label: "Test" },
    { id: "e2e", label: "Browser tests" },
  ],
  multiple: true,
  recommended: ["lint", "test", "gone"],
};

const text: Question = { id: "q3", text: "Name the service.", free_text: true };

describe("ask forms", () => {
  test("the agent's recommendation is preselected", () => {
    assert.deepEqual(draftOf(single).choices, ["c2"]);
    assert.deepEqual(draftOf(multiple).choices, ["lint", "test"]);
    assert.deepEqual(draftOf(text).choices, []);
  });

  test("one choice replaces the last, and several toggle", () => {
    assert.deepEqual(pick(single, draftOf(single), "c1").choices, ["c1"]);
    const toggled = pick(multiple, draftOf(multiple), "lint");
    assert.deepEqual(toggled.choices, ["test"]);
    assert.deepEqual(pick(multiple, toggled, "e2e").choices, ["test", "e2e"]);
  });

  test("Other takes own words in place of the choices", () => {
    const other = {
      ...pick(single, draftOf(single), undefined),
      text: " DuckDB ",
    };
    assert.ok(takesText(single, other));
    assert.ok(!takesText(single, draftOf(single)));
    assert.deepEqual(answersOf([single], new Map([["q1", other]])), [
      { question: "q1", choices: [], text: "DuckDB" },
    ]);
  });

  test("every kind of question answers in the agent's order", () => {
    const drafts = new Map([
      ["q3", { ...draftOf(text), text: "storage" }],
      ["q2", pick(multiple, draftOf(multiple), "e2e")],
    ]);
    assert.deepEqual(answersOf([single, multiple, text], drafts), [
      { question: "q1", choices: ["c2"] },
      { question: "q2", choices: ["lint", "test", "e2e"] },
      { question: "q3", choices: [], text: "storage" },
    ]);
  });

  test("a blank question has no answer", () => {
    assert.deepEqual(answersOf([text], new Map()), []);
    const cleared = pick(
      multiple,
      pick(multiple, draftOf(multiple), "lint"),
      "test",
    );
    assert.deepEqual(answersOf([multiple], new Map([["q2", cleared]])), []);
  });
});
