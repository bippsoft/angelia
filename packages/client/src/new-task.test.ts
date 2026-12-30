import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Task } from "@angelia/protocol";

import { errorCode, RpcError } from "./errors.ts";
import type { DaemonInfo } from "./http.ts";
import {
  approveEnvrc,
  listOffers,
  newPreparation,
  type Preparation,
  prepare,
  type Requester,
} from "./new-task.ts";

interface Call {
  method: string;
  params: unknown;
  daemon?: string;
  thread?: string;
}

/** A requester that records each call and answers from `answers`. */
function scripted(
  answers: Record<
    string,
    (params: Record<string, unknown>, daemon?: string) => unknown
  >,
): { client: Requester; calls: Call[] } {
  const calls: Call[] = [];
  const client = {
    request: (
      method: string,
      params: Record<string, unknown>,
      options?: { daemon?: string; thread?: string },
    ) => {
      calls.push({
        method,
        params,
        daemon: options?.daemon,
        thread: options?.thread,
      });
      const answer = answers[method];
      if (answer === undefined)
        return Promise.reject(
          new RpcError(method, {
            code: errorCode.methodNotFound,
            message: "method not found",
          }),
        );
      try {
        return Promise.resolve(answer(params, options?.daemon));
      } catch (error) {
        return Promise.reject(error as Error);
      }
    },
  } as unknown as Requester;
  return { client, calls };
}

function daemon(id: string, revoked = false): DaemonInfo {
  return {
    id,
    tenant: "default",
    name: `host-${id}`,
    enrolled_by: "u-1",
    enrolled_at: 1,
    revoked_at: revoked ? 2 : null,
    connected: !revoked,
  };
}

function task(revision: number, extra: Partial<Task> = {}): Task {
  return {
    id: "ta-1",
    daemon: "d-1",
    repository: "re-1",
    agent: "claude",
    state: "created",
    revision,
    created_at: 1_000,
    updated_at: 1_000 + revision,
    ...extra,
  };
}

/** A daemon and coordinator that accept every step. */
function accepting(overrides: Parameters<typeof scripted>[0] = {}) {
  let revision = 1;
  let held = task(1);
  return scripted({
    "task/update": (params) => {
      held = {
        ...held,
        revision: ++revision,
        state: (params.state as Task["state"] | undefined) ?? held.state,
        workspace: (params.workspace as string | undefined) ?? held.workspace,
      };
      return held;
    },
    "workspace/create": () => ({
      task: "ta-1",
      repository: "re-1",
      vcs: "jj",
      path: "/state/workspaces/ta-1",
      base: "0".repeat(40),
    }),
    "environment/resolve": () => ({
      task: "ta-1",
      source: "envrc",
      set: [],
      unset: [],
    }),
    "turn/start": () => ({ turn: "tu-1" }),
    ...overrides,
  });
}

describe("listOffers", () => {
  test("offers repositories only from daemons that answer", async () => {
    const { client, calls } = scripted({
      "repository/list": (_params, id) => {
        if (id === "d-2")
          throw new RpcError("repository/list", {
            code: errorCode.daemonUnavailable,
            message: "the daemon is not connected",
          });
        return {
          repositories: [{ id: "re-1", path: "/src/angelia", vcs: "jj" }],
        };
      },
    });
    const offers = await listOffers(client, [
      daemon("d-1"),
      daemon("d-2"),
      daemon("d-3", true),
    ]);
    assert.deepEqual(
      calls.map((call) => call.daemon),
      ["d-1", "d-2"],
    );
    assert.deepEqual(offers, [
      {
        daemon: "d-1",
        name: "host-d-1",
        status: "connected",
        repositories: [{ id: "re-1", path: "/src/angelia", vcs: "jj" }],
      },
      { daemon: "d-2", name: "host-d-2", status: "unreachable" },
    ]);
  });

  test("reports a daemon that refuses the listing", async () => {
    const { client } = scripted({});
    const [offer] = await listOffers(client, [daemon("d-1")]);
    assert.equal(offer?.status, "failed");
  });
});

describe("prepare", () => {
  test("runs every step in order and ends running", async () => {
    const { client, calls } = accepting();
    const seen: Preparation[] = [];
    const done = await prepare(
      client,
      newPreparation(task(1), "Fix the bug"),
      (p) => seen.push(p),
    );
    assert.deepEqual(
      calls.map((call) => call.method),
      [
        "task/update",
        "workspace/create",
        "task/update",
        "environment/resolve",
        "turn/start",
        "task/update",
      ],
    );
    assert.deepEqual(calls[0]?.params, { task: "ta-1", state: "preparing" });
    assert.deepEqual(calls[2]?.params, {
      task: "ta-1",
      workspace: "/state/workspaces/ta-1",
    });
    assert.equal(calls[1]?.daemon, "d-1");
    assert.deepEqual(calls[4], {
      method: "turn/start",
      params: { text: "Fix the bug", agent: "claude" },
      daemon: "d-1",
      thread: "ta-1",
    });
    assert.equal(done.task.state, "running");
    assert.equal(done.task.workspace, "/state/workspaces/ta-1");
    assert.deepEqual(
      Object.values(done.steps).map((step) => step.status),
      ["done", "done", "done"],
    );
    // Each step is published as running before it is done.
    assert.equal(seen[0]?.steps.workspace.status, "running");
  });

  test("stops at a failed step and resumes there", async () => {
    let fail = true;
    const { client, calls } = accepting({
      "environment/resolve": () => {
        if (fail)
          throw new RpcError("environment/resolve", {
            code: errorCode.environmentRefused,
            message: "the devShell did not build",
          });
        return {
          task: "ta-1",
          source: "flake",
          set: [],
          unset: [],
          flake: {
            shell: "x",
            lock_drift: false,
            cache_hit: true,
            build_ms: 1,
          },
        };
      },
    });
    const failed = await prepare(
      client,
      newPreparation(task(1), "go"),
      () => {},
    );
    assert.deepEqual(failed.steps.environment, {
      status: "failed",
      message: "the devShell did not build",
    });
    assert.equal(failed.steps.agent.status, "pending");

    fail = false;
    calls.length = 0;
    const done = await prepare(client, failed, () => {});
    assert.deepEqual(
      calls.map((call) => call.method),
      ["environment/resolve", "turn/start", "task/update"],
    );
    assert.deepEqual(done.steps.environment, {
      status: "done",
      detail: "Built from the flake devShell, from the cache",
    });
  });

  test("waits for an .envrc approval and approves by its hash", async () => {
    let approved = false;
    const request = {
      task: "ta-1",
      repository: "re-1",
      path: "/state/workspaces/ta-1/.envrc",
      sha256: "a".repeat(64),
      content: "use flake\n",
    };
    const { client, calls } = accepting({
      "environment/resolve": () => {
        if (!approved)
          throw new RpcError("environment/resolve", {
            code: errorCode.envrcUnapproved,
            message: "unapproved",
            data: request,
          });
        return { task: "ta-1", source: "envrc", set: [], unset: [] };
      },
      "envrc/approve": () => {
        approved = true;
        return null;
      },
    });
    const waiting = await prepare(
      client,
      newPreparation(task(1), "go"),
      () => {},
    );
    assert.deepEqual(waiting.steps.environment, {
      status: "approval",
      request,
    });

    await approveEnvrc(client, waiting);
    assert.deepEqual(calls.at(-1), {
      method: "envrc/approve",
      params: { task: "ta-1", sha256: request.sha256 },
      daemon: "d-1",
      thread: undefined,
    });
    const done = await prepare(client, waiting, () => {});
    assert.equal(done.task.state, "running");
  });

  test("the first turn takes the choice `firstTurn` gives", async () => {
    const { client, calls } = accepting();
    const asked: Task[] = [];
    await prepare(
      client,
      newPreparation(task(1), "Plan the change"),
      () => {},
      (from) => {
        asked.push(from);
        return Promise.resolve({ model: "claude-haiku-5-5", mode: "plan" });
      },
    );
    assert.equal(asked[0]?.agent, "claude");
    assert.deepEqual(
      calls.find((call) => call.method === "turn/start"),
      {
        method: "turn/start",
        params: {
          text: "Plan the change",
          agent: "claude",
          model: "claude-haiku-5-5",
          mode: "plan",
        },
        daemon: "d-1",
        thread: "ta-1",
      },
    );
  });

  test("a failed `firstTurn` leaves the choice out", async () => {
    const { client, calls } = accepting();
    await prepare(
      client,
      newPreparation(task(1), "go"),
      () => {},
      () => Promise.reject(new Error("no harness list")),
    );
    assert.deepEqual(
      calls.find((call) => call.method === "turn/start")?.params,
      { text: "go", agent: "claude" },
    );
  });

  test("names a daemon that cannot start agents yet", async () => {
    const { client } = accepting({ "turn/start": undefined as never });
    const stopped = await prepare(
      client,
      newPreparation(task(1), "go"),
      () => {},
    );
    assert.deepEqual(stopped.steps.agent, {
      status: "failed",
      message: "This daemon does not start agents yet.",
    });
    assert.equal(stopped.task.state, "preparing");
  });

  test("a failed workspace keeps the move, so a retry does not repeat it", async () => {
    let refuse = true;
    const { client, calls } = accepting({
      "workspace/create": () => {
        if (refuse) {
          refuse = false;
          throw new RpcError("workspace/create", {
            code: errorCode.workspaceRefused,
            message: "the repository has no commit",
          });
        }
        return {
          task: "ta-1",
          repository: "re-1",
          vcs: "jj",
          path: "/state/workspaces/ta-1",
          base: "0".repeat(40),
        };
      },
    });
    const failed = await prepare(
      client,
      newPreparation(task(1), "go"),
      () => {},
    );
    assert.equal(failed.task.state, "preparing");
    assert.equal(failed.steps.workspace.status, "failed");

    calls.length = 0;
    const done = await prepare(client, failed, () => {});
    assert.deepEqual(
      calls.map((call) => call.method),
      [
        "workspace/create",
        "task/update",
        "environment/resolve",
        "turn/start",
        "task/update",
      ],
    );
    assert.equal(done.task.state, "running");
  });

  test("keeps the state a daemon reported when its agent started", async () => {
    const { client } = accepting({
      "task/update": (params) => {
        if (params.state === "running")
          throw new RpcError("task/update", {
            code: errorCode.taskTransitionRefused,
            message: "a task in `review` cannot move to `running`",
            data: { from: "review", to: "running" },
          });
        return task(2, { state: "preparing" });
      },
    });
    const done = await prepare(client, newPreparation(task(1), "go"), () => {});
    assert.equal(done.steps.agent.status, "done");
    assert.equal(done.task.state, "review");
  });

  test("skips the move to preparing on a task already moved", async () => {
    const { client, calls } = accepting();
    await prepare(
      client,
      newPreparation(task(2, { state: "preparing" }), "go"),
      () => {},
    );
    assert.equal(calls[0]?.method, "workspace/create");
  });
});
