// What the composer and the status line of ADR 0026 read from a thread, and
// the prompt history the composer searches, under ADR 0087. Each function
// takes the thread as `applyThreadEvent` leaves it, so a view recomputes
// them whenever a turn notification arrives.
import type {
  Task,
  Thread,
  Turn,
  TurnId,
  TurnStartParams,
} from "@angelia/protocol";

import type { TurnChoice } from "./harness.ts";

/** What the status line and the inspector footer show for a thread. */
export interface ThreadStatus {
  /** The model of the latest turn that named one, or of the thread. */
  model: string | undefined;
  /** The turn the agent is working on, which the composer can stop. */
  running: TurnId | undefined;
  /**
   * The share of the context window in use after the latest turn that
   * reported both numbers, from 0 to 100.
   */
  context: number | undefined;
  /** The cost of every turn that reported one, in US dollars. */
  cost: number | undefined;
}

/** The status of `thread`, or of no thread while it is read. */
export function threadStatus(thread: Thread | undefined): ThreadStatus {
  const turns: readonly Turn[] = thread?.turns ?? [];
  let model: string | undefined;
  let context: number | undefined;
  let cost: number | undefined;
  let running: TurnId | undefined;
  for (const turn of turns) {
    if (turn.model != null) model = turn.model;
    if (turn.status === "in_progress") running = turn.id;
    const usage = turn.usage;
    if (usage == null) continue;
    const window = usage.context_window ?? 0;
    if (usage.context_tokens != null && window > 0)
      context = Math.min(
        100,
        Math.round((usage.context_tokens / window) * 100),
      );
    if (usage.cost_usd != null) cost = (cost ?? 0) + usage.cost_usd;
  }
  return { model: model ?? thread?.model ?? undefined, running, context, cost };
}

/** A cost in US dollars as the inspector shows it, such as `$0.42`. */
export function formatCost(usd: number): string {
  if (usd > 0 && usd < 0.005) return "<$0.01";
  return `$${usd.toFixed(2)}`;
}

/**
 * Context use and cost as ADR 0059 shows them, such as `Context 38% ·
 * $0.42`, or `undefined` while the agent reported neither.
 */
export function usageLabel(status: ThreadStatus): string | undefined {
  const parts: string[] = [];
  if (status.context !== undefined) parts.push(`Context ${status.context}%`);
  if (status.cost !== undefined) parts.push(formatCost(status.cost));
  return parts.length === 0 ? undefined : parts.join(" · ");
}

/**
 * The params of the `turn/start` a prompt sends. Every turn names the
 * task's agent, since the first one must and the daemon ignores it on a
 * later one. `choice` holds the `model`, `thinking` and `mode` that
 * `turnChoice` kept from the composer's controls, for a daemon whose
 * `harness/list` reports them.
 */
export function turnParams(
  task: Task,
  text: string,
  choice: TurnChoice = {},
): TurnStartParams {
  return { text, agent: task.agent, ...choice };
}

/** The states in which a task takes a prompt from the composer. */
const PROMPTABLE: ReadonlySet<Task["state"]> = new Set([
  "running",
  "waiting",
  "review",
]);

/**
 * Why the composer of `task` sends nothing, or `undefined` when it can.
 * Before the agent starts, the task creation flow of ADR 0068 sends the
 * first prompt, and a task that is landing, landed, failed or archived has
 * no agent to take one.
 */
export function composerBlocked(task: Task): string | undefined {
  if (PROMPTABLE.has(task.state)) return undefined;
  if (task.state === "created" || task.state === "preparing")
    return "The composer opens once the agent starts.";
  return "This task takes no more prompts.";
}

/** The most prompts the device keeps. */
export const HISTORY_LIMIT = 100;

/** The prompts of the user in `thread`, newest first. */
export function promptsOf(thread: Thread | undefined): string[] {
  const prompts: string[] = [];
  for (const turn of thread?.turns ?? [])
    for (const item of turn.items ?? [])
      if (item.content.type === "user_message") prompts.push(item.content.text);
  return prompts.reverse();
}

/**
 * One history from several, newest first, in the order given. A prompt
 * that repeats keeps its first place, and blank prompts are left out.
 */
export function mergeHistory(
  ...lists: readonly (readonly string[])[]
): string[] {
  const seen = new Set<string>();
  const merged: string[] = [];
  for (const list of lists)
    for (const prompt of list) {
      if (prompt.trim() === "" || seen.has(prompt)) continue;
      seen.add(prompt);
      merged.push(prompt);
    }
  return merged;
}

/** `history` with `prompt` first and at most `limit` entries. */
export function rememberPrompt(
  history: readonly string[],
  prompt: string,
  limit = HISTORY_LIMIT,
): string[] {
  return mergeHistory([prompt], history).slice(0, limit);
}

/**
 * The prompts that hold every word of `query`, ignoring case, in the order
 * of `history`. An empty query matches every prompt.
 */
export function searchPrompts(
  history: readonly string[],
  query: string,
): string[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return history.filter((prompt) => {
    const text = prompt.toLowerCase();
    return words.every((word) => text.includes(word));
  });
}
