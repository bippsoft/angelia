// The tenant's tasks for the session sidebar of ADR 0058. The `task/list`
// subscription lists them after every connect, `task/changed` carries each
// later change, and `mergeTasks` keeps the higher revision of each task.
import { mergeTasks } from "@angelia/client";
import type { Task, TaskId, TaskState } from "@angelia/protocol";
import type { IconName } from "@angelia/ui";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";
import { listTaskEnvironments } from "./environments.ts";

export interface TaskView {
  tasks: ReadonlyMap<TaskId, Task>;
  /** The revision of each task when the user last had it open. */
  seen: ReadonlyMap<TaskId, number>;
  /** Whether a listing arrived since the page loaded or the user logged in. */
  listed: boolean;
  /** Why the last listing failed. */
  error: string | undefined;
}

/**
 * How the sidebar and the task screen show each state, with the icons of
 * ADR 0059. That record gives archived tasks no icon, since the sidebar puts
 * them away, so an archived task opened by its address shows the dot.
 */
export const TASK_STATES: Readonly<
  Record<TaskState, { icon: IconName; label: string }>
> = {
  created: { icon: "dot", label: "Created" },
  preparing: { icon: "dot", label: "Preparing" },
  running: { icon: "run", label: "Running" },
  waiting: { icon: "alert", label: "Waiting on you" },
  review: { icon: "eye", label: "Ready for review" },
  landing: { icon: "up", label: "Landing" },
  landed: { icon: "check", label: "Landed" },
  failed: { icon: "x", label: "Failed" },
  archived: { icon: "dot", label: "Archived" },
};

const EMPTY: TaskView = {
  tasks: new Map(),
  seen: new Map(),
  listed: false,
  error: undefined,
};

let view = EMPTY;
let open: TaskId | undefined;
const listeners = new Set<() => void>();

function publish(next: TaskView): void {
  view = next;
  listeners.forEach((listener) => listener());
}

/** `seen` with the open task marked at its current revision. */
function seeOpen(
  tasks: ReadonlyMap<TaskId, Task>,
  seen: ReadonlyMap<TaskId, number>,
): ReadonlyMap<TaskId, number> {
  const task = open === undefined ? undefined : tasks.get(open);
  if (task === undefined || seen.get(task.id) === task.revision) return seen;
  return new Map(seen).set(task.id, task.revision);
}

function receive(incoming: readonly Task[], listing: boolean): void {
  listTaskEnvironments(incoming, listing);
  const tasks = mergeTasks(view.tasks, incoming);
  // The first listing is the baseline, so only later changes count as unread.
  let seen = view.seen;
  if (listing && !view.listed)
    seen = new Map([...tasks.values()].map((task) => [task.id, task.revision]));
  seen = seeOpen(tasks, seen);
  if (tasks === view.tasks && seen === view.seen && (view.listed || !listing))
    return;
  publish({
    tasks,
    seen,
    listed: view.listed || listing,
    error: listing ? undefined : view.error,
  });
}

client.subscribe({
  method: "task/list",
  params: { subscribe: true },
  onResult: ({ tasks }) => receive(tasks, true),
  onError: (error) => publish({ ...view, error: error.message }),
});

client.on("task/changed", ({ task }) => receive([task], false));

/** Records the task the user has open, which is never unread. */
export function openTask(id: TaskId | undefined): void {
  open = id;
  const seen = seeOpen(view.tasks, view.seen);
  if (seen !== view.seen) publish({ ...view, seen });
}

export function openTaskId(): TaskId | undefined {
  return open;
}

/** Forgets every task, for the next user to log in. */
export function resetTasks(): void {
  open = undefined;
  publish(EMPTY);
}

export function currentTasks(): TaskView {
  return view;
}

export function useTasks(): TaskView {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => view,
  );
}

export function isUnread(view: TaskView, task: Task): boolean {
  return (view.seen.get(task.id) ?? 0) < task.revision;
}

/**
 * The tasks the sidebar lists, newest first. Archived tasks are put away.
 * Tasks created in the same millisecond sort by id descending, since task
 * ids are UUIDv7 and so ordered by creation.
 */
export function sidebarTasks(tasks: ReadonlyMap<TaskId, Task>): Task[] {
  return [...tasks.values()]
    .filter((task) => task.state !== "archived")
    .sort(
      (a, b) =>
        b.created_at - a.created_at || (a.id > b.id ? -1 : a.id < b.id ? 1 : 0),
    );
}
