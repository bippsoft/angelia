import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Harness, HarnessModel, Thread } from "@angelia/protocol";

import {
  composerControls,
  inMenu,
  levelFor,
  mergeHarnesses,
  newTaskChoice,
  pickModel,
  threadChoice,
  turnChoice,
} from "./harness.ts";

const EFFORTS = ["low", "medium", "high", "xhigh", "max"].map((id) => ({
  id,
  name: id,
}));

const claudeModel = (id: string, name: string, extra = {}): HarnessModel => ({
  id,
  name,
  levels: EFFORTS,
  ...extra,
});

/** Claude Code as ADR 0083 reports it, with no default level. */
const claude: Harness = {
  agent: "claude",
  name: "Claude Code",
  ready: true,
  models: [
    claudeModel("claude-fable-5-2", "Fable 5.2"),
    claudeModel("claude-opus-5-6", "Opus 5.6", { default: true }),
    claudeModel("claude-sonnet-5-6", "Sonnet 5.6"),
    claudeModel("claude-haiku-5-5", "Haiku 5.5"),
  ],
  modes: ["build", "plan"],
};

/** A Codex harness whose models name their default levels. */
const codex: Harness = {
  agent: "codex",
  name: "Codex",
  ready: true,
  models: [
    {
      id: "gpt-5.5-codex",
      name: "GPT-5.5 Codex",
      default: true,
      levels: [
        { id: "low", name: "low" },
        { id: "medium", name: "medium" },
        { id: "high", name: "high" },
      ],
      default_level: "medium",
    },
    {
      id: "gpt-5.5-mini",
      name: "GPT-5.5 Mini",
      levels: [{ id: "low", name: "low" }],
      default_level: "low",
    },
    { id: "gpt-old", name: "GPT Old", hidden: true },
  ],
  modes: ["build", "plan"],
};

/** A harness that reports no controls, as an older daemon's does. */
const bare: Harness = { agent: "acp", name: "ACP", ready: true };

const thread = (extra: Partial<Thread> = {}): Thread => ({
  id: "ta-1",
  turns: [],
  ...extra,
});

describe("levelFor", () => {
  test("keeps an advertised level and otherwise takes the default", () => {
    const [main, mini] = codex.models ?? [];
    assert.equal(levelFor(main, "high"), "high");
    assert.equal(levelFor(mini, "high"), "low");
    assert.equal(levelFor(claude.models?.[0], "max"), "max");
    assert.equal(levelFor(claude.models?.[0], "ultra"), undefined);
    assert.equal(levelFor(undefined, "high"), undefined);
  });
});

describe("newTaskChoice", () => {
  test("no daemon answer and unset defaults choose nothing", () => {
    assert.deepEqual(newTaskChoice(undefined, { mode: "plan" }), {});
    assert.deepEqual(newTaskChoice(claude, {}), {});
    assert.deepEqual(newTaskChoice(codex, {}), { thinking: "medium" });
  });

  test("the stored model, level and mode apply to their harness", () => {
    assert.deepEqual(
      newTaskChoice(claude, {
        model: { harness: "claude", model: "claude-haiku-5-5" },
        thinking: {
          harness: "claude",
          model: "claude-haiku-5-5",
          level: "xhigh",
        },
        mode: "plan",
      }),
      { model: "claude-haiku-5-5", thinking: "xhigh", mode: "plan" },
    );
  });

  test("a stored level of another model gives the model's default", () => {
    const thinking = {
      harness: "codex",
      model: "gpt-5.5-mini",
      level: "low",
    };
    assert.deepEqual(newTaskChoice(codex, { thinking }), {
      thinking: "medium",
    });
    assert.deepEqual(
      newTaskChoice(claude, {
        model: { harness: "claude", model: "claude-sonnet-5-6" },
        thinking: { ...thinking, harness: "claude", model: "claude-opus-5-6" },
      }),
      { model: "claude-sonnet-5-6" },
    );
  });

  test("a level the model no longer advertises gives its default", () => {
    assert.deepEqual(
      newTaskChoice(codex, {
        model: { harness: "codex", model: "gpt-5.5-mini" },
        thinking: { harness: "codex", model: "gpt-5.5-mini", level: "high" },
      }),
      { model: "gpt-5.5-mini", thinking: "low" },
    );
  });

  test("a stored level applies to the harness default model", () => {
    assert.deepEqual(
      newTaskChoice(claude, {
        thinking: { harness: "claude", model: "claude-opus-5-6", level: "max" },
      }),
      { thinking: "max" },
    );
  });

  test("defaults of another harness or a model not listed are left out", () => {
    assert.deepEqual(
      newTaskChoice(claude, {
        model: { harness: "codex", model: "gpt-5.5-codex" },
      }),
      {},
    );
    assert.deepEqual(
      newTaskChoice(claude, {
        model: { harness: "claude", model: "claude-gone-1" },
      }),
      {},
    );
    assert.deepEqual(newTaskChoice(bare, { mode: "plan" }), {});
  });
});

describe("the composer menu", () => {
  test("unset `composer_models` lists every model not hidden", () => {
    const [, , hidden] = codex.models ?? [];
    assert.ok(hidden !== undefined);
    assert.equal(inMenu("codex", hidden, undefined), false);
    assert.equal(
      inMenu("codex", hidden, [{ harness: "codex", model: "gpt-old" }]),
      true,
    );
    assert.equal(
      inMenu("claude", hidden, [{ harness: "codex", model: "gpt-old" }]),
      false,
    );
  });

  test("the menu keeps the current model that the filter leaves out", () => {
    const only = [{ harness: "claude", model: "claude-sonnet-5-6" }];
    const controls = composerControls(
      claude,
      thread({ model: "claude-haiku-5-5" }),
      {},
      only,
    );
    assert.deepEqual(
      controls.models.map(({ id }) => id),
      ["claude-sonnet-5-6", "claude-haiku-5-5"],
    );
    assert.equal(controls.model?.id, "claude-haiku-5-5");
  });
});

describe("composerControls", () => {
  test("a harness without controls shows none", () => {
    const controls = composerControls(bare, thread(), {}, undefined);
    assert.deepEqual(controls.models, []);
    assert.deepEqual(controls.levels, []);
    assert.equal(controls.planOnly, false);
    assert.deepEqual(
      composerControls(undefined, thread(), {}, undefined).models,
      [],
    );
  });

  test("the thread's choice shows until the user picks another", () => {
    const recorded = thread({
      model: "gpt-5.5-codex",
      turns: [
        { id: "tu-1", status: "completed", thinking: "high", mode: "plan" },
      ],
    });
    const controls = composerControls(codex, recorded, {}, undefined);
    assert.equal(controls.model?.id, "gpt-5.5-codex");
    assert.equal(controls.level, "high");
    assert.equal(controls.defaultLevel, "medium");
    assert.equal(controls.mode, "plan");
    assert.deepEqual(
      controls.models.map(({ id }) => id),
      ["gpt-5.5-codex", "gpt-5.5-mini"],
    );
    const picked = composerControls(
      codex,
      recorded,
      { mode: "build" },
      undefined,
    );
    assert.equal(picked.mode, "build");
  });

  test("a new model keeps the level it advertises, else its default", () => {
    const controls = composerControls(codex, thread(), {}, undefined);
    assert.equal(controls.level, "medium");
    const [main, mini] = codex.models ?? [];
    assert.ok(main !== undefined && mini !== undefined);
    const high = composerControls(codex, thread(), { thinking: "high" }, []);
    assert.deepEqual(pickModel(high, { thinking: "high" }, mini), {
      model: "gpt-5.5-mini",
      thinking: "low",
    });
    const low = composerControls(codex, thread(), { thinking: "low" }, []);
    assert.deepEqual(pickModel(low, { thinking: "low" }, mini), {
      model: "gpt-5.5-mini",
      thinking: "low",
    });
    const claudeControls = composerControls(claude, thread(), {}, []);
    const [fable] = claude.models ?? [];
    assert.ok(fable !== undefined);
    assert.deepEqual(pickModel(claudeControls, { thinking: "max" }, fable), {
      model: "claude-fable-5-2",
    });
  });
});

describe("turnChoice", () => {
  test("sends only what the user changed from the thread's choice", () => {
    const recorded = thread({ model: "claude-opus-5-6" });
    assert.deepEqual(turnChoice(claude, recorded, {}), {});
    assert.deepEqual(
      turnChoice(claude, recorded, {
        model: "claude-opus-5-6",
        thinking: "max",
        mode: "plan",
      }),
      { thinking: "max", mode: "plan" },
    );
    assert.deepEqual(
      turnChoice(claude, thread(), { thinking: "low" }),
      { thinking: "low" },
      "a level of the harness default model",
    );
  });

  test("sends nothing the harness does not report", () => {
    assert.deepEqual(
      turnChoice(bare, thread(), { model: "x", thinking: "y", mode: "plan" }),
      {},
    );
    assert.deepEqual(turnChoice(undefined, thread(), { mode: "plan" }), {});
    assert.deepEqual(
      turnChoice(claude, thread(), { model: "claude-gone", thinking: "ultra" }),
      {},
    );
  });
});

test("threadChoice takes the latest turn that names each member", () => {
  assert.deepEqual(threadChoice(undefined), {});
  assert.deepEqual(
    threadChoice(
      thread({
        model: "a",
        thinking: "low",
        turns: [
          { id: "tu-1", status: "completed", model: "b", mode: "plan" },
          { id: "tu-2", status: "completed", thinking: "high" },
        ],
      }),
    ),
    { model: "b", thinking: "high", mode: "plan" },
  );
});

test("mergeHarnesses joins what several daemons report", () => {
  const other: Harness = {
    ...claude,
    name: "Claude Code on dev-02",
    models: [
      claudeModel("claude-opus-5-6", "Opus 5.6"),
      claudeModel("claude-next-6", "Next 6"),
    ],
    modes: ["plan"],
  };
  const merged = mergeHarnesses([
    [claude, bare],
    [other, codex],
  ]);
  assert.deepEqual(
    merged.map(({ agent }) => agent),
    ["claude", "acp", "codex"],
  );
  assert.equal(merged[0]?.name, "Claude Code");
  assert.deepEqual(
    merged[0]?.models?.map(({ id }) => id),
    [
      "claude-fable-5-2",
      "claude-opus-5-6",
      "claude-sonnet-5-6",
      "claude-haiku-5-5",
      "claude-next-6",
    ],
  );
  assert.deepEqual(merged[0]?.modes, ["build", "plan"]);
  assert.deepEqual(claude.models?.length, 4, "the input is unchanged");
});
