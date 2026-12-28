// The environment of each task as this page learned it, under ADR 0073 and
// ADR 0078. `environment/status` and `environment/changed` reach every
// client of the tenant, so a build or an `.envrc` approval that another
// client asked for shows here too. The answers to `environment/resolve`
// reach only the page that asked, which is the preparation of ADR 0068 or
// the environment view. After each listing of the tasks, which follows
// every connect and so every reload, the page reads the records of each
// daemon with `environment/list`. A record in a listing never replaces an
// event the page received after it asked.
import {
  describeError,
  type EnvironmentOutcome,
  type EnvironmentRecord,
  listEnvironments,
  needsUser,
  recordFromDaemon,
  recordOutcome,
  recordStatus,
  resolveEnvironment,
} from "@angelia/client";
import type { DaemonId, Task, TaskId } from "@angelia/protocol";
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
/** How many records changed since the page loaded, and when each task's last did. */
let changes = 0;
const changedAt = new Map<TaskId, number>();
/** The daemons listed since the last listing of the tasks. */
const listed = new Set<DaemonId>();

function update(id: TaskId, change: Partial<EnvironmentView>): void {
  if (change.record !== undefined) changedAt.set(id, ++changes);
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

client.on("environment/changed", (entry) =>
  update(entry.task, { record: recordFromDaemon(entry) }),
);

/**
 * Reads the records of each daemon of `tasks` that is not listed yet.
 * `relist` lists every daemon again, which a listing of the tasks does
 * after each connect. A daemon that does not answer is tried again with
 * the next task of it the page learns.
 */
export function listTaskEnvironments(
  tasks: readonly Task[],
  relist: boolean,
): void {
  if (relist) listed.clear();
  for (const daemon of new Set(tasks.map((task) => task.daemon))) {
    if (listed.has(daemon)) continue;
    listed.add(daemon);
    const asked = changes;
    listEnvironments(client, daemon).then(
      (records) => {
        for (const record of records)
          if ((changedAt.get(record.task) ?? 0) <= asked)
            update(record.task, { record });
      },
      () => listed.delete(daemon),
    );
  }
}

/** Forgets every environment, for the next user to log in. */
export function resetEnvironments(): void {
  views = new Map();
  changes = 0;
  changedAt.clear();
  listed.clear();
  listeners.forEach((listener) => listener());
}
