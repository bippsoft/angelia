// The task creation flow of ADR 0068. The client lists the repositories of
// every daemon that answers, records the task, and then prepares it step by
// step on the daemon, since no daemon prepares a task on its own yet under
// ADR 0057.
import type {
  DaemonId,
  EnvrcApprovalRequest,
  Repository,
  Task,
  ThreadId,
} from "@angelia/protocol";

import type { ProtocolClient } from "./client.ts";
import {
  type EnvironmentOutcome,
  resolveEnvironment,
  SOURCE_DESCRIPTIONS,
} from "./environment.ts";
import { errorCode, RpcError } from "./errors.ts";
import type { TurnChoice } from "./harness.ts";
import type { DaemonInfo } from "./http.ts";

/** What the flow needs of the protocol client. */
export type Requester = Pick<ProtocolClient, "request">;

/**
 * The agents a new task can name, in the order the form offers them. The
 * form still offers the two harnesses whose binaries every daemon carries
 * under ADR 0032, while `harness/list` of ADR 0060 chooses the first turn's
 * model, level and mode.
 */
export const AGENTS: readonly string[] = ["claude", "codex"];

/** A checkout lasts up to 10 minutes under ADR 0057. */
export const WORKSPACE_TIMEOUT_MS = 11 * 60_000;

/** One enrolled daemon and what it answered to `repository/list`. */
export type DaemonOffer =
  | {
      daemon: DaemonId;
      name: string;
      status: "connected";
      repositories: Repository[];
    }
  | { daemon: DaemonId; name: string; status: "unreachable" }
  | { daemon: DaemonId; name: string; status: "failed"; message: string };

/**
 * Asks each daemon that is not revoked for its repositories. A daemon that
 * is not connected is answered for by the coordinator with -32001, so only
 * a daemon that answers itself offers repositories.
 */
export async function listOffers(
  client: Requester,
  daemons: readonly DaemonInfo[],
): Promise<DaemonOffer[]> {
  const live = daemons.filter((daemon) => daemon.revoked_at === null);
  return Promise.all(
    live.map(async ({ id, name }): Promise<DaemonOffer> => {
      const base = { daemon: id, name: name ?? id };
      try {
        const { repositories } = await client.request(
          "repository/list",
          {},
          { daemon: id },
        );
        return { ...base, status: "connected", repositories };
      } catch (error) {
        if (
          error instanceof RpcError &&
          error.code === errorCode.daemonUnavailable
        )
          return { ...base, status: "unreachable" };
        return { ...base, status: "failed", message: describeError(error) };
      }
    }),
  );
}

/** The steps after `task/create`, in the order they run. */
export const STEPS = ["workspace", "environment", "agent"] as const;
export type Step = (typeof STEPS)[number];

export type StepState =
  | { status: "pending" }
  | { status: "running" }
  | { status: "done"; detail: string }
  | { status: "failed"; message: string }
  /** The `.envrc` waits for the user's approval under ADR 0061. */
  | { status: "approval"; request: EnvrcApprovalRequest };

export interface Preparation {
  task: Task;
  prompt: string;
  steps: Readonly<Record<Step, StepState>>;
  /** What the last `environment/resolve` of the environment step answered. */
  environment: EnvironmentOutcome | undefined;
}

/** A sentence for the user from a failed request. */
export function describeError(error: unknown): string {
  if (error instanceof RpcError) {
    if (error.code === errorCode.daemonUnavailable)
      return "The daemon is not connected.";
    if (error.code === errorCode.methodNotFound)
      return error.method === "turn/start"
        ? "This daemon does not start agents yet."
        : `This daemon does not handle \`${error.method}\`.`;
    return error.message;
  }
  return error instanceof Error ? error.message : String(error);
}

/**
 * Moves a task whose agent started to `running`. A daemon that hosts
 * sessions reports `running` itself under ADR 0065, so the coordinator
 * refuses the move from the state the daemon already reported, and the
 * task keeps that state.
 */
async function markRunning(client: Requester, task: Task): Promise<Task> {
  try {
    return await client.request("task/update", {
      task: task.id,
      state: "running",
    });
  } catch (error) {
    const from = (error as RpcError).data as { from?: unknown } | undefined;
    if (
      error instanceof RpcError &&
      error.code === errorCode.taskTransitionRefused &&
      (from?.from === "running" ||
        from?.from === "waiting" ||
        from?.from === "review")
    )
      return { ...task, state: from.from };
    throw error;
  }
}

export function newPreparation(task: Task, prompt: string): Preparation {
  const pending: StepState = { status: "pending" };
  return {
    task,
    prompt,
    steps: { workspace: pending, environment: pending, agent: pending },
    environment: undefined,
  };
}

/** The step that runs next, or `undefined` once every step is done. */
export function nextStep(preparation: Preparation): Step | undefined {
  return STEPS.find((step) => preparation.steps[step].status !== "done");
}

/**
 * Runs the steps of `preparation` from the first one not done, and calls
 * `publish` after each change. It stops at a failed step and at an `.envrc`
 * that waits for approval, and calling it again resumes there. Every step
 * can be repeated, since `workspace/create` returns the workspace a task
 * already has. `firstTurn` gives the model, level and mode of the first
 * turn from the defaults of ADR 0060, and a failure leaves them out.
 */
export async function prepare(
  client: Requester,
  start: Preparation,
  publish: (preparation: Preparation) => void,
  firstTurn: (task: Task) => Promise<TurnChoice> = () => Promise.resolve({}),
): Promise<Preparation> {
  let preparation = start;
  const set = (step: Step, state: StepState, task = preparation.task) => {
    preparation = {
      ...preparation,
      task,
      steps: { ...preparation.steps, [step]: state },
    };
    publish(preparation);
  };
  const daemon = preparation.task.daemon;

  for (
    let step = nextStep(preparation);
    step !== undefined;
    step = nextStep(preparation)
  ) {
    set(step, { status: "running" });
    try {
      if (step === "workspace") {
        let task = preparation.task;
        // The moved task is kept at once, so a retry after a failed
        // `workspace/create` does not ask for the same move again.
        if (task.state === "created") {
          task = await client.request("task/update", {
            task: task.id,
            state: "preparing",
          });
          set(step, { status: "running" }, task);
        }
        const workspace = await client.request(
          "workspace/create",
          { task: task.id, repository: task.repository },
          { daemon, timeoutMs: WORKSPACE_TIMEOUT_MS },
        );
        if (task.workspace !== workspace.path)
          task = await client.request("task/update", {
            task: task.id,
            workspace: workspace.path,
          });
        set(step, { status: "done", detail: workspace.path }, task);
      } else if (step === "environment") {
        const outcome = await resolveEnvironment(client, preparation.task);
        preparation = { ...preparation, environment: outcome };
        if (outcome.kind === "approval") {
          set(step, { status: "approval", request: outcome.request });
          return preparation;
        }
        if (outcome.kind === "refused") {
          set(step, { status: "failed", message: outcome.message });
          return preparation;
        }
        const { environment } = outcome;
        const cached =
          environment.flake?.cache_hit === true ? ", from the cache" : "";
        set(step, {
          status: "done",
          detail: `${SOURCE_DESCRIPTIONS[environment.source]}${cached}`,
        });
      } else {
        // The thread of a task is named by the task id under ADR 0068.
        const thread: ThreadId = preparation.task.id;
        const choice = await firstTurn(preparation.task).catch(
          (): TurnChoice => ({}),
        );
        await client.request(
          "turn/start",
          {
            text: preparation.prompt,
            agent: preparation.task.agent,
            ...choice,
          },
          { daemon, thread },
        );
        const task = await markRunning(client, preparation.task);
        set(step, { status: "done", detail: `Started ${task.agent}` }, task);
      }
    } catch (error) {
      set(step, { status: "failed", message: describeError(error) });
      return preparation;
    }
  }
  return preparation;
}

/** Approves the `.envrc` the environment step waits on, by the hash it showed. */
export async function approveEnvrc(
  client: Requester,
  preparation: Preparation,
): Promise<void> {
  const state = preparation.steps.environment;
  if (state.status !== "approval")
    throw new Error("no .envrc waits for approval");
  await client.request(
    "envrc/approve",
    { task: preparation.task.id, sha256: state.request.sha256 },
    { daemon: preparation.task.daemon },
  );
}
