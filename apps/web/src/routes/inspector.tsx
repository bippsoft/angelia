import type { Task } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import { Link, useParams } from "@tanstack/react-router";

import { registry } from "../commands.ts";
import { useLayout } from "../layout.ts";
import { useTasks } from "../tasks.ts";

/** What the open task waits on the user for, from its state alone. */
function waitingItems(task: Task | undefined): number {
  return task?.state === "waiting" || task?.state === "review" ? 1 : 0;
}

/**
 * The inspector of ADR 0059 beside the open view, or its 56 px rail. It holds
 * Waiting on you, which becomes Before landing for a task in review, then the
 * Plan, then context use and cost. The task state is all it has to show
 * until the chat surface supplies approvals, questions and the plan.
 */
export function Inspector() {
  const { inspector, details } = useLayout();
  const { taskId } = useParams({ strict: false });
  const task = useTasks().tasks.get(taskId ?? "");
  const count = waitingItems(task);
  const badge = count > 0 && (
    <span className="count">
      {count}
      <span className="visually-hidden"> waiting on you</span>
    </span>
  );

  if (!inspector)
    return (
      <aside className="column inspector-rail" aria-label="Inspector, hidden">
        <button
          type="button"
          className="icon-button"
          aria-label="Show inspector"
          aria-keyshortcuts={registry.ariaKeys("inspector.toggle")}
          onClick={() => registry.run("inspector.toggle")}
        >
          <Icon name="chev" className="flipped" />
        </button>
        {badge}
      </aside>
    );

  return (
    <aside className="column inspector" aria-label="Inspector">
      <header className="column-header">
        <h2>
          Inspector
          {badge}
        </h2>
        <button
          type="button"
          className="icon-button"
          aria-label="Hide inspector"
          aria-keyshortcuts={registry.ariaKeys("inspector.toggle")}
          onClick={() => registry.run("inspector.toggle")}
        >
          <Icon name="chev" />
        </button>
      </header>
      <div className="column-body">
        {task?.state === "review" ? (
          <section className="inspector-section" aria-label="Before landing">
            <h3>Before landing</h3>
            <p className="item attention">
              <Icon name="eye" />
              Review the change
            </p>
          </section>
        ) : (
          <section className="inspector-section" aria-label="Waiting on you">
            <h3>Waiting on you</h3>
            {task?.state === "waiting" ? (
              <Link
                to="/tasks/$taskId"
                params={{ taskId: task.id }}
                className="item attention"
              >
                <Icon name="alert" />
                Answer the agent
              </Link>
            ) : (
              <p className="hint">
                {task === undefined
                  ? "Open a session to see what waits on you."
                  : "Nothing waits on you."}
              </p>
            )}
          </section>
        )}
        <section className="inspector-section" aria-label="Plan">
          <h3>
            <Icon name="todo" />
            Plan
          </h3>
          <p className="hint">No plan yet.</p>
        </section>
      </div>
      <footer className="column-footer">
        <p className="hint">No context use or cost yet</p>
        {details && (
          <p className="hint">
            {registry.keys("inspector.toggle")} shows or hides the inspector
          </p>
        )}
      </footer>
    </aside>
  );
}
