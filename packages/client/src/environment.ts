// The environment of each task as a client learns it, under ADR 0073 and
// ADR 0078. A client knows what the answers to its own
// `environment/resolve` requests said, what the `environment/status`
// notifications of every build in the tenant said, and what the daemon's
// own records say through `environment/list` and `environment/changed`.
// `recordStatus`, `recordOutcome` and `recordFromDaemon` fold each of them
// into one `EnvironmentRecord` per task, and the later event wins.
import type {
  DaemonId,
  Environment,
  EnvironmentPhase,
  EnvironmentSource,
  EnvironmentStatus,
  EnvrcApprovalRequest,
  Task,
  TaskEnvironment,
  TaskId,
} from "@angelia/protocol";

import type { ProtocolClient } from "./client.ts";
import { errorCode, RpcError } from "./errors.ts";

/** An `.envrc` export has 30 minutes and a devShell build 60 minutes on the daemon. */
export const ENVIRONMENT_TIMEOUT_MS = 61 * 60_000;

/** The sources in the order of ADR 0018, as the environment view lists them. */
export const SOURCE_ORDER: readonly EnvironmentSource[] = [
  "envrc",
  "flake",
  "devenv",
  "fallback",
];

/** A sentence for each source, as the preparation and the view show it. */
export const SOURCE_DESCRIPTIONS: Readonly<Record<EnvironmentSource, string>> =
  {
    envrc: "Loaded from .envrc",
    flake: "Built from the flake devShell",
    devenv: "Read from devenv.nix, which this daemon does not build until M2",
    fallback: "Built from a generated fallback flake",
  };

/** What answered an `environment/resolve` request. */
export type EnvironmentOutcome =
  | { kind: "resolved"; environment: Environment }
  /** The `.envrc` waits for the user's approval under ADR 0061. */
  | { kind: "approval"; request: EnvrcApprovalRequest }
  /** A refusal, with the failed status a build or `devenv.nix` carries. */
  | { kind: "refused"; message: string; status: EnvironmentStatus | undefined };

/**
 * How far the environment of a task has come. `approval` is an `.envrc`
 * that waits on the user, and `failed` covers every refusal.
 */
export type { EnvironmentPhase };

export const PHASE_LABELS: Readonly<Record<EnvironmentPhase, string>> = {
  building: "building",
  ready: "ready",
  approval: "needs approval",
  failed: "failed",
};

export interface EnvironmentRecord {
  task: TaskId;
  phase: EnvironmentPhase;
  /** The source, unknown after a refusal that names none. */
  source: EnvironmentSource | undefined;
  /** The flake output, or `devenv.nix` for the source `devenv`. */
  shell: string | undefined;
  /** The last lines of the build, oldest first. */
  log: readonly string[];
  /** Why the environment failed. */
  error: string | undefined;
  /** The `.envrc` that waits on the user, in the `approval` phase. */
  approval: EnvrcApprovalRequest | undefined;
  /** The answer of the last resolution, while the phase is `ready`. */
  environment: Environment | undefined;
}

/** Folds an `environment/status` notification into the record it updates. */
export function recordStatus(
  held: EnvironmentRecord | undefined,
  status: EnvironmentStatus,
): EnvironmentRecord {
  return {
    task: status.task,
    phase: status.state,
    source: status.source,
    shell: status.shell,
    log: status.log ?? [],
    error: status.state === "failed" ? (status.error ?? undefined) : undefined,
    approval: undefined,
    // A ready status comes before the answer that carries the facts, and a
    // new build makes the earlier facts stale.
    environment:
      status.state === "ready" && held?.source === status.source
        ? held.environment
        : undefined,
  };
}

/** Folds the answer to an `environment/resolve` request into the record. */
export function recordOutcome(
  held: EnvironmentRecord | undefined,
  task: TaskId,
  outcome: EnvironmentOutcome,
): EnvironmentRecord {
  switch (outcome.kind) {
    case "resolved": {
      const { environment } = outcome;
      return {
        task,
        phase: "ready",
        source: environment.source,
        shell: environment.flake?.shell ?? undefined,
        log: held?.source === environment.source ? held.log : [],
        error: undefined,
        approval: undefined,
        environment,
      };
    }
    case "approval":
      return {
        task,
        phase: "approval",
        source: "envrc",
        shell: undefined,
        log: [],
        error: undefined,
        approval: outcome.request,
        environment: undefined,
      };
    case "refused": {
      const { status } = outcome;
      return {
        task,
        phase: "failed",
        source: status?.source ?? held?.source,
        shell: status?.shell ?? held?.shell,
        log: status?.log ?? [],
        error: status?.error ?? outcome.message,
        approval: undefined,
        environment: undefined,
      };
    }
  }
}

/**
 * The record the daemon keeps of a task, from `environment/list` or
 * `environment/changed`, as the record of this client.
 */
export function recordFromDaemon(entry: TaskEnvironment): EnvironmentRecord {
  return {
    task: entry.task,
    phase: entry.phase,
    source: entry.source ?? undefined,
    shell: entry.shell ?? undefined,
    log: entry.log ?? [],
    error: entry.error ?? undefined,
    approval: entry.approval ?? undefined,
    environment: entry.environment ?? undefined,
  };
}

/**
 * The records `daemon` keeps of its tasks. A daemon that is not connected,
 * or one that predates `environment/list`, throws.
 */
export async function listEnvironments(
  client: Pick<ProtocolClient, "request">,
  daemon: DaemonId,
): Promise<EnvironmentRecord[]> {
  const { environments } = await client.request(
    "environment/list",
    {},
    { daemon },
  );
  return environments.map(recordFromDaemon);
}

/** The short form beside a session, such as `flake · ready`. */
export function environmentLabel(record: EnvironmentRecord): string {
  const phase = PHASE_LABELS[record.phase];
  return record.source === undefined ? phase : `${record.source} · ${phase}`;
}

/**
 * Resolves the environment of `task` on its daemon. An `.envrc` that waits
 * for approval and an environment the daemon refuses come back as an
 * outcome, while an error that says nothing of the environment, such as a
 * daemon that is not connected, is thrown.
 */
export async function resolveEnvironment(
  client: Pick<ProtocolClient, "request">,
  task: Pick<Task, "id" | "daemon">,
  rebuild = false,
): Promise<EnvironmentOutcome> {
  try {
    const environment = await client.request(
      "environment/resolve",
      rebuild ? { task: task.id, rebuild } : { task: task.id },
      { daemon: task.daemon, timeoutMs: ENVIRONMENT_TIMEOUT_MS },
    );
    return { kind: "resolved", environment };
  } catch (error) {
    if (error instanceof RpcError) {
      if (
        error.code === errorCode.envrcUnapproved &&
        isApprovalRequest(error.data)
      )
        return { kind: "approval", request: error.data };
      if (error.code === errorCode.environmentRefused)
        return {
          kind: "refused",
          message: error.message,
          status: isStatus(error.data) ? error.data : undefined,
        };
    }
    throw error;
  }
}

function isApprovalRequest(data: unknown): data is EnvrcApprovalRequest {
  if (typeof data !== "object" || data === null) return false;
  const { sha256, content, path } = data as Record<string, unknown>;
  return (
    typeof sha256 === "string" &&
    typeof content === "string" &&
    typeof path === "string"
  );
}

function isStatus(data: unknown): data is EnvironmentStatus {
  if (typeof data !== "object" || data === null) return false;
  const { source, state, shell } = data as Record<string, unknown>;
  return (
    typeof source === "string" &&
    (SOURCE_ORDER as readonly unknown[]).includes(source) &&
    typeof state === "string" &&
    typeof shell === "string"
  );
}
