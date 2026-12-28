// The agent thread of a task as a client holds it, under ADR 0008 and
// ADR 0070. `thread/read` gives the whole thread, and the daemon's turn and
// item notifications change it afterwards. `applyThreadEvent` folds one
// notification into a thread and returns a new one, so a view can compare
// by identity.
import type {
  Item,
  ItemDeltaParams,
  ItemNotification,
  Thread,
  Turn,
  TurnNotification,
} from "@angelia/protocol";

/** The daemon notifications that change a thread. */
export const THREAD_EVENTS = [
  "turn/started",
  "turn/completed",
  "item/started",
  "item/updated",
  "item/delta",
] as const;

export type ThreadEvent =
  | { method: "turn/started" | "turn/completed"; params: TurnNotification }
  | { method: "item/started" | "item/updated"; params: ItemNotification }
  | { method: "item/delta"; params: ItemDeltaParams };

/** `turns` with the turn `id` replaced by what `change` returns. */
function withTurn(
  turns: readonly Turn[],
  id: string,
  change: (held: Turn | undefined) => Turn | undefined,
): Turn[] | undefined {
  const index = turns.findIndex((turn) => turn.id === id);
  const next = change(index < 0 ? undefined : turns[index]);
  if (next === undefined) return undefined;
  if (index < 0) return [...turns, next];
  return turns.map((turn, at) => (at === index ? next : turn));
}

/** The item with `text` appended to the member a delta extends. */
function grow(item: Item, text: string): Item | undefined {
  const content = item.content;
  switch (content.type) {
    case "user_message":
    case "agent_message":
    case "thinking":
      return { ...item, content: { ...content, text: content.text + text } };
    case "tool_call":
      return {
        ...item,
        content: { ...content, output: (content.output ?? "") + text },
      };
    default:
      return undefined;
  }
}

/**
 * The thread after one notification. A turn notification keeps the items
 * the thread holds, since it carries none. An item notification replaces
 * the item by id or appends it, and an item of a turn the thread lacks
 * starts that turn. A delta for an item the thread lacks changes nothing.
 */
export function applyThreadEvent(thread: Thread, event: ThreadEvent): Thread {
  const turns = thread.turns ?? [];
  let next: Turn[] | undefined;
  switch (event.method) {
    case "turn/started":
    case "turn/completed": {
      const { turn } = event.params;
      next = withTurn(turns, turn.id, (held) => ({
        ...turn,
        items: held?.items ?? [],
      }));
      break;
    }
    case "item/started":
    case "item/updated": {
      const { turn, item } = event.params;
      next = withTurn(turns, turn, (held) => {
        const items = held?.items ?? [];
        const index = items.findIndex((known) => known.id === item.id);
        return {
          ...(held ?? { id: turn, status: "in_progress" }),
          items:
            index < 0
              ? [...items, item]
              : items.map((known, at) => (at === index ? item : known)),
        };
      });
      break;
    }
    case "item/delta": {
      const { turn, item, text } = event.params;
      next = withTurn(turns, turn, (held) => {
        const items = held?.items;
        const index = items?.findIndex((known) => known.id === item) ?? -1;
        const target = index < 0 ? undefined : items?.[index];
        const grown = target === undefined ? undefined : grow(target, text);
        if (held === undefined || items === undefined || grown === undefined)
          return undefined;
        return {
          ...held,
          items: items.map((known, at) => (at === index ? grown : known)),
        };
      });
      break;
    }
  }
  return next === undefined ? thread : { ...thread, turns: next };
}
