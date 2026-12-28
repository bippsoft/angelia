import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { Environment, EnvironmentStatus } from "@angelia/protocol";

import {
  ENVIRONMENT_TIMEOUT_MS,
  environmentLabel,
  type EnvironmentRecord,
  listEnvironments,
  recordFromDaemon,
  recordOutcome,
  recordStatus,
  resolveEnvironment,
} from "./environment.ts";
import { errorCode, RpcError } from "./errors.ts";

const SHELL = "devShells.x86_64-linux.default";

function status(extra: Partial<EnvironmentStatus> = {}): EnvironmentStatus {
  return {
    task: "ta-1",
    source: "flake",
    state: "building",
    shell: SHELL,
    log: ["evaluating flake"],
    ...extra,
  };
}

const flake: Environment = {
  task: "ta-1",
  source: "flake",
  set: ["PATH"],
  unset: [],
  flake: { shell: SHELL, lock_drift: true, cache_hit: false, build_ms: 41_000 },
};

const request = {
  task: "ta-1",
  repository: "re-1",
  path: "/state/workspaces/ta-1/.envrc",
  sha256: "a".repeat(64),
  content: "use flake\n",
};

describe("environment records", () => {
  test("a build moves from building to ready with its facts", () => {
    const building = recordStatus(undefined, status());
    assert.equal(building.phase, "building");
    assert.equal(environmentLabel(building), "flake · building");

    const ready = recordStatus(
      building,
      status({ state: "ready", log: ["built"] }),
    );
    const answered = recordOutcome(ready, "ta-1", {
      kind: "resolved",
      environment: flake,
    });
    assert.equal(answered.phase, "ready");
    assert.equal(answered.environment, flake);
    assert.deepEqual(answered.log, ["built"]);
    assert.equal(environmentLabel(answered), "flake · ready");

    // A new build of the same task makes the facts stale.
    const again = recordStatus(answered, status());
    assert.equal(again.environment, undefined);
  });

  test("a failed build keeps its last lines and its error", () => {
    const failed = recordOutcome(recordStatus(undefined, status()), "ta-1", {
      kind: "refused",
      message: "the devShell did not build: exit 1",
      status: status({
        state: "failed",
        log: ["error: builder failed"],
        error: "exit 1",
      }),
    });
    assert.equal(failed.phase, "failed");
    assert.deepEqual(failed.log, ["error: builder failed"]);
    assert.equal(failed.error, "exit 1");
    assert.equal(environmentLabel(failed), "flake · failed");
  });

  test("devenv is a source the daemon refuses until M2", () => {
    const refused = recordOutcome(undefined, "ta-1", {
      kind: "refused",
      message: "devenv environments arrive in M2",
      status: status({
        source: "devenv",
        state: "failed",
        shell: "devenv.nix",
        log: [],
        error: "devenv environments arrive in M2",
      }),
    });
    assert.equal(environmentLabel(refused), "devenv · failed");
  });

  test("a refusal without a status keeps the source it knew", () => {
    const held = recordOutcome(undefined, "ta-1", {
      kind: "resolved",
      environment: { task: "ta-1", source: "envrc", set: [], unset: [] },
    });
    const refused = recordOutcome(held, "ta-1", {
      kind: "refused",
      message: "direnv failed",
      status: undefined,
    });
    assert.equal(refused.source, "envrc");
    assert.equal(refused.error, "direnv failed");
    assert.equal(
      environmentLabel(
        recordOutcome(undefined, "ta-1", {
          kind: "refused",
          message: "no workspace",
          status: undefined,
        }),
      ),
      "failed",
    );
  });

  test("an .envrc that waits on the user holds its request", () => {
    const waiting: EnvironmentRecord = recordOutcome(undefined, "ta-1", {
      kind: "approval",
      request,
    });
    assert.equal(waiting.phase, "approval");
    assert.equal(waiting.approval, request);
    assert.equal(environmentLabel(waiting), "envrc · needs approval");
    // A build that another client starts afterwards replaces the request.
    assert.equal(recordStatus(waiting, status()).approval, undefined);
  });
});

describe("resolveEnvironment", () => {
  function answering(answer: () => unknown) {
    const calls: unknown[][] = [];
    const client = {
      request: (...args: unknown[]) => {
        calls.push(args);
        try {
          return Promise.resolve(answer());
        } catch (error) {
          return Promise.reject(error as Error);
        }
      },
    } as unknown as Parameters<typeof resolveEnvironment>[0];
    return { client, calls };
  }

  const task = { id: "ta-1", daemon: "d-1" };

  test("asks the task's daemon and passes rebuild only when set", async () => {
    const { client, calls } = answering(() => flake);
    assert.deepEqual(await resolveEnvironment(client, task), {
      kind: "resolved",
      environment: flake,
    });
    await resolveEnvironment(client, task, true);
    assert.deepEqual(calls, [
      [
        "environment/resolve",
        { task: "ta-1" },
        { daemon: "d-1", timeoutMs: ENVIRONMENT_TIMEOUT_MS },
      ],
      [
        "environment/resolve",
        { task: "ta-1", rebuild: true },
        { daemon: "d-1", timeoutMs: ENVIRONMENT_TIMEOUT_MS },
      ],
    ]);
  });

  test("turns the two environment errors into outcomes", async () => {
    const unapproved = answering(() => {
      throw new RpcError("environment/resolve", {
        code: errorCode.envrcUnapproved,
        message: "unapproved",
        data: request,
      });
    });
    assert.deepEqual(await resolveEnvironment(unapproved.client, task), {
      kind: "approval",
      request,
    });

    const failed = status({ state: "failed", error: "exit 1" });
    const refused = answering(() => {
      throw new RpcError("environment/resolve", {
        code: errorCode.environmentRefused,
        message: "did not build",
        data: failed,
      });
    });
    assert.deepEqual(await resolveEnvironment(refused.client, task), {
      kind: "refused",
      message: "did not build",
      status: failed,
    });

    const bare = answering(() => {
      throw new RpcError("environment/resolve", {
        code: errorCode.environmentRefused,
        message: "no workspace",
      });
    });
    assert.deepEqual(await resolveEnvironment(bare.client, task), {
      kind: "refused",
      message: "no workspace",
      status: undefined,
    });
  });

  test("throws an error that says nothing of the environment", async () => {
    const { client } = answering(() => {
      throw new RpcError("environment/resolve", {
        code: errorCode.daemonUnavailable,
        message: "not connected",
      });
    });
    await assert.rejects(resolveEnvironment(client, task), RpcError);
  });
});

describe("the daemon's records", () => {
  test("a listing names the daemon and becomes records", async () => {
    const calls: unknown[][] = [];
    const client = {
      request: (...args: unknown[]) => {
        calls.push(args);
        return Promise.resolve({
          environments: [
            {
              task: "ta-1",
              phase: "approval",
              source: "envrc",
              approval: request,
            },
            {
              task: "ta-2",
              phase: "ready",
              source: "flake",
              shell: SHELL,
              environment: { ...flake, task: "ta-2" },
            },
          ],
        });
      },
    } as unknown as Parameters<typeof listEnvironments>[0];
    const [waiting, ready] = await listEnvironments(client, "d-1");
    assert.deepEqual(calls, [["environment/list", {}, { daemon: "d-1" }]]);
    assert.deepEqual(waiting, {
      task: "ta-1",
      phase: "approval",
      source: "envrc",
      shell: undefined,
      log: [],
      error: undefined,
      approval: request,
      environment: undefined,
    });
    assert.equal(ready && environmentLabel(ready), "flake · ready");
    assert.equal(ready?.environment?.flake?.build_ms, 41_000);
  });

  test("a failed record keeps its error and its last lines", () => {
    const failed = recordFromDaemon({
      task: "ta-1",
      phase: "failed",
      source: "flake",
      shell: SHELL,
      log: ["error: attribute missing"],
      error: "nix exited with status 1",
    });
    assert.equal(failed.error, "nix exited with status 1");
    assert.deepEqual(failed.log, ["error: attribute missing"]);
    assert.equal(failed.approval, undefined);
  });
});
