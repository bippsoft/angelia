// The approval and ask requests waiting on the user under ADR 0019, ADR 0081
// and ADR 0086. Every client of the tenant receives each `approval/request`
// and `ask/request`, and the handler's answer waits until the user acts in
// the dock. The daemon takes the first answer and updates the request's item,
// so an `item/updated` that moves the item out of `pending`, or the end of
// its turn, removes the request here without an answer. Such a request is
// never answered, since a result would count as the user's if it reached the
// daemon first. The daemon ignores an error answer under ADR 0089. It sends a
// waiting request again under the same id when it reconnects and when this
// page reads the request's thread, and the newer handler call takes the place
// of the older one.
import type {
  ApprovalParams,
  ApprovalResponse,
  AskParams,
  AskResponse,
  ItemId,
  Routing,
  TaskId,
  TurnId,
} from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { client } from "./connection.ts";

export type Waiting =
  | {
      kind: "approval";
      task: TaskId;
      item: ItemId;
      turn: TurnId;
      params: ApprovalParams;
    }
  | {
      kind: "ask";
      task: TaskId;
      item: ItemId;
      turn: TurnId;
      params: AskParams;
    };

interface Entry {
  waiting: Waiting;
  resolve: (result: ApprovalResponse | AskResponse) => void;
}

const entries = new Map<string, Entry>();
let views: readonly Waiting[] = [];
const listeners = new Set<() => void>();

const keyOf = (task: TaskId, item: ItemId) => `${task} ${item}`;

function publish(): void {
  views = [...entries.values()].map((entry) => entry.waiting);
  listeners.forEach((listener) => listener());
}

function add(waiting: Waiting, resolve: Entry["resolve"]): void {
  entries.set(keyOf(waiting.task, waiting.item), { waiting, resolve });
  publish();
}

function drop(key: string): Entry | undefined {
  const entry = entries.get(key);
  if (entry === undefined) return undefined;
  entries.delete(key);
  publish();
  return entry;
}

/** The task of a request, which is its thread under ADR 0068. */
function taskOf(routing: Routing): TaskId | undefined {
  return routing.thread ?? undefined;
}

/** Answers `approval/request` and `ask/request` from the dock. */
export function listenForApprovals(): void {
  client.handle(
    "approval/request",
    (params, routing) =>
      new Promise<ApprovalResponse>((resolve) => {
        const task = taskOf(routing);
        if (task === undefined) return;
        const { item, turn } = params;
        add({ kind: "approval", task, item, turn, params }, (result) =>
          resolve(result as ApprovalResponse),
        );
      }),
  );
  client.handle(
    "ask/request",
    (params, routing) =>
      new Promise<AskResponse>((resolve) => {
        const task = taskOf(routing);
        if (task === undefined) return;
        const { item, turn } = params;
        add({ kind: "ask", task, item, turn, params }, (result) =>
          resolve(result as AskResponse),
        );
      }),
  );
  client.on("item/updated", ({ item }, routing) => {
    const task = taskOf(routing);
    if (task !== undefined && item.status !== "pending")
      drop(keyOf(task, item.id));
  });
  client.on("turn/completed", ({ turn }, routing) => {
    const task = taskOf(routing);
    for (const [key, entry] of [...entries])
      if (entry.waiting.task === task && entry.waiting.turn === turn.id)
        drop(key);
  });
}

/** Sends the user's answer to an approval and removes it from the dock. */
export function answerApproval(
  task: TaskId,
  item: ItemId,
  response: ApprovalResponse,
): void {
  drop(keyOf(task, item))?.resolve(response);
}

/** Sends the user's answers to an ask form and removes it from the dock. */
export function answerAsk(
  task: TaskId,
  item: ItemId,
  response: AskResponse,
): void {
  drop(keyOf(task, item))?.resolve(response);
}

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

/** Every request waiting on the user, oldest first. */
export function useWaiting(): readonly Waiting[] {
  return useSyncExternalStore(subscribe, () => views);
}
