// The agent thread of the open task, under ADR 0077. The thread of a task
// carries the task's id under ADR 0068. Opening the task registers
// `thread/read` as a subscription, so the read runs again after every
// reconnect, and the daemon's turn and item notifications change the thread
// once its first read has answered. The daemon sends the answer and the
// notifications over one connection in order, so a notification that came
// before the answer is already in it.
import {
  applyThreadEvent,
  describeError,
  THREAD_EVENTS,
  type ThreadEvent,
} from "@angelia/client";
import type { DaemonId, TaskId, Thread } from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";

export interface ThreadView {
  /** The thread, absent until the first read answers. */
  thread: Thread | undefined;
  /** Why the last read failed. */
  error: string | undefined;
}

const NONE: ThreadView = { thread: undefined, error: undefined };

let views: ReadonlyMap<TaskId, ThreadView> = new Map();
const listeners = new Set<() => void>();

function update(id: TaskId, view: ThreadView | undefined): void {
  const next = new Map(views);
  if (view === undefined) next.delete(id);
  else next.set(id, view);
  views = next;
  listeners.forEach((listener) => listener());
}

/**
 * Reads the thread of task `id` from its daemon and keeps it current until
 * the returned function runs, which forgets it.
 */
export function watchThread(id: TaskId, daemon: DaemonId): () => void {
  update(id, NONE);
  const unsubscribe = client.subscribe({
    method: "thread/read",
    params: {},
    daemon,
    thread: id,
    onResult: (thread) => {
      if (views.has(id)) update(id, { thread, error: undefined });
    },
    onError: (error) => {
      const held = views.get(id);
      if (held !== undefined)
        update(id, { ...held, error: describeError(error) });
    },
  });
  return () => {
    unsubscribe();
    update(id, undefined);
  };
}

for (const method of THREAD_EVENTS)
  client.on(method, (params, routing) => {
    const id = routing.thread;
    const thread = id == null ? undefined : views.get(id)?.thread;
    if (id == null || thread === undefined) return;
    const next = applyThreadEvent(thread, { method, params } as ThreadEvent);
    if (next !== thread) update(id, { thread: next, error: undefined });
  });

export function useThread(id: TaskId): ThreadView {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => views.get(id) ?? NONE,
  );
}
