// The agent's plan as the chat shows it, under ADR 0084. Every `todo_list`
// item of a thread is one revision of the plan, and each revision replaces
// the whole list. `planOf` folds the revisions in thread order into one
// tree, so the chat shows the plan once, at its latest revision. A step that
// an earlier revision held and a later one leaves out stays in the tree. It
// keeps its place after the step it followed, and it is abandoned unless it
// was completed.
import type { ItemId, Thread, TodoEntry, TodoStatus } from "@angelia/protocol";

/** Where a step of the plan is. `abandoned` is never sent by an agent. */
export type PlanStatus = TodoStatus | "abandoned";

export interface PlanStep extends Omit<TodoEntry, "status"> {
  status: PlanStatus;
}

export interface PlanPhase {
  /** The phase the agent named, absent for steps that name none. */
  name?: string;
  steps: PlanStep[];
}

export interface Plan {
  /** The `todo_list` item of the latest revision, where the tree shows. */
  item: ItemId;
  /** Every step in the order of the latest revision. */
  steps: PlanStep[];
  /** The steps grouped by phase, in the order each phase first appears. */
  phases: PlanPhase[];
  /** Why the agent last changed the plan, when it said. */
  explanation?: string;
}

/**
 * The steps of `entries`, each with a key that names its text and how many
 * steps of the same text come before it, so two equal steps stay apart.
 */
function keyed(entries: readonly TodoEntry[]): [string, PlanStep][] {
  const seen = new Map<string, number>();
  return entries.map((entry) => {
    const count = seen.get(entry.text) ?? 0;
    seen.set(entry.text, count + 1);
    return [`${count}\u0000${entry.text}`, { ...entry }];
  });
}

/** The plan of `thread`, or undefined when the agent made none. */
export function planOf(thread: Thread | undefined): Plan | undefined {
  let item: ItemId | undefined;
  let explanation: string | undefined;
  let merged: [string, PlanStep][] = [];
  for (const turn of thread?.turns ?? [])
    for (const { id, content } of turn.items ?? []) {
      if (content.type !== "todo_list") continue;
      item = id;
      explanation = content.explanation ?? undefined;
      const next = keyed(content.entries);
      const held = new Set(next.map(([key]) => key));
      let after: string | undefined;
      for (const [key, step] of merged) {
        if (!held.has(key)) {
          const at =
            after === undefined
              ? 0
              : next.findIndex(([placed]) => placed === after) + 1;
          const status =
            step.status === "completed" ? "completed" : "abandoned";
          next.splice(at, 0, [key, { ...step, status }]);
          held.add(key);
        }
        after = key;
      }
      merged = next;
    }
  if (item === undefined) return undefined;

  const steps = merged.map(([, step]) => step);
  const phases: PlanPhase[] = [];
  for (const step of steps) {
    const name = step.phase ?? undefined;
    let phase = phases.find((held) => held.name === name);
    if (phase === undefined) {
      phase = name === undefined ? { steps: [] } : { name, steps: [] };
      phases.push(phase);
    }
    phase.steps.push(step);
  }
  return { item, steps, phases, ...(explanation ? { explanation } : {}) };
}

/**
 * The steps a folded plan still shows. These are the steps in progress, or
 * the first pending step when none is, or the last step when every step is
 * finished.
 */
export function currentSteps(plan: Plan): PlanStep[] {
  const running = plan.steps.filter((step) => step.status === "in_progress");
  if (running.length > 0) return running;
  const next = plan.steps.find((step) => step.status === "pending");
  if (next !== undefined) return [next];
  return plan.steps.slice(-1);
}
