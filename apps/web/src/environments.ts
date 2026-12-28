// The environment of each task as this page learned it, under ADR 0073.
// `environment/status` reaches every client of the tenant, so a build that
// another client started shows here too. The answers to `environment/resolve`
// reach only the page that asked, which is the preparation of ADR 0068 or
// the environment view. The records live in the page's memory, so a reload
// knows no environment until a build reports or the user resolves it.
import {
  describeError,
  type EnvironmentOutcome,
  type EnvironmentRecord,
  needsUser,
  recordOutcome,
  recordStatus,
  resolveEnvironment,
} from "@angelia/client";
import type { Task, TaskId } from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";

/** The id of the build log in the environment view, which a failed build links to. */
export const BUILD_LOG = "build-log";

export interface EnvironmentView {
  record: EnvironmentRecord | undefined;
  /** Whether the environment view has a request running. */
  busy: boolean;
  /** Why the view's last request failed for a reason outside the environment. */
  error: string | undefined;
}

const NONE: EnvironmentView = {
  record: undefined,
  busy: false,
  error: undefined,
};

let views: ReadonlyMap<TaskId, EnvironmentView> = new Map();
const listeners = new Set<() => void>();

function update(id: TaskId, change: Partial<EnvironmentView>): void {
  views = new Map(views).set(id, { ...(views.get(id) ?? NONE), ...change });
  listeners.forEach((listener) => listener());
}

function useStore<T>(select: () => T): T {
  return useSyncExternalStore((notify) => {
    listeners.add(notify);
    return () => listeners.delete(notify);
  }, select);
}

export function useEnvironment(id: TaskId | undefined): EnvironmentView {
  return useStore(() => (id === undefined ? NONE : (views.get(id) ?? NONE)));
}

export function useEnvironments(): ReadonlyMap<TaskId, EnvironmentView> {
  return useStore(() => views);
}

export function currentEnvironments(): ReadonlyMap<TaskId, EnvironmentView> {
  return views;
}

/**
 * Whether a task waits on the user, which is the attention of ADR 0058 or
 * an `.envrc` that waits for approval.
 */
export function taskNeedsUser(
  task: Task,
  environments: ReadonlyMap<TaskId, EnvironmentView>,
): boolean {
  return (
    needsUser(task.state) ||
    environments.get(task.id)?.record?.phase === "approval"
  );
}

/** Records what an `environment/resolve` of the preparation answered. */
export function recordEnvironment(
  id: TaskId,
  outcome: EnvironmentOutcome,
): void {
  update(id, { record: recordOutcome(views.get(id)?.record, id, outcome) });
}

/** Resolves the environment of `task` again, building anew with `rebuild`. */
export async function resolveTaskEnvironment(
  task: Task,
  rebuild: boolean,
): Promise<void> {
  if (views.get(task.id)?.busy === true) return;
  update(task.id, { busy: true, error: undefined });
  try {
    const outcome = await resolveEnvironment(client, task, rebuild);
    update(task.id, {
      busy: false,
      record: recordOutcome(views.get(task.id)?.record, task.id, outcome),
    });
  } catch (error) {
    update(task.id, { busy: false, error: describeError(error) });
  }
}

/**
 * Approves the `.envrc` the record waits on by the hash it showed, then
 * resolves the environment again.
 */
export async function approveTaskEnvrc(task: Task): Promise<void> {
  const held = views.get(task.id);
  const request = held?.record?.approval;
  if (request === undefined || held?.busy === true) return;
  update(task.id, { busy: true, error: undefined });
  try {
    await client.request(
      "envrc/approve",
      { task: task.id, sha256: request.sha256 },
      { daemon: task.daemon },
    );
  } catch (error) {
    update(task.id, {
      busy: false,
      error: `The approval failed. ${describeError(error)}`,
    });
    return;
  }
  update(task.id, { busy: false });
  await resolveTaskEnvironment(task, false);
}

client.on("environment/status", (status) =>
  update(status.task, {
    record: recordStatus(views.get(status.task)?.record, status),
  }),
);

/** Forgets every environment, for the next user to log in. */
export function resetEnvironments(): void {
  views = new Map();
  listeners.forEach((listener) => listener());
}
