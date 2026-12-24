// The tenant's tasks as a client holds them under ADR 0054. A listing and a
// change can cross, and two changes can arrive out of commit order, so the
// copy with the higher revision of each task wins.
import type { Task, TaskId, TaskState } from "@angelia/protocol";

/**
 * Adds `incoming` to `tasks` and keeps the higher revision of each task. It
 * returns `tasks` itself when nothing newer arrived, so a caller can skip
 * the update.
 */
export function mergeTasks(
  tasks: ReadonlyMap<TaskId, Task>,
  incoming: readonly Task[],
): ReadonlyMap<TaskId, Task> {
  let next: Map<TaskId, Task> | undefined;
  for (const task of incoming) {
    const held = (next ?? tasks).get(task.id);
    if (held !== undefined && held.revision >= task.revision) continue;
    next ??= new Map(tasks);
    next.set(task.id, task);
  }
  return next ?? tasks;
}

/**
 * Whether a task in `state` waits on the user, for an approval or an answer
 * while `waiting` and for a review of its change while in `review`.
 */
export function needsUser(state: TaskState): boolean {
  return state === "waiting" || state === "review";
}
