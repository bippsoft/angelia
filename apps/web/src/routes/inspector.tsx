import { type EnvironmentPhase, usageLabel } from "@angelia/client";
import type { Task } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import { Link, useParams } from "@tanstack/react-router";

import { registry } from "../commands.ts";
import { BUILD_LOG, useEnvironment } from "../environments.ts";
import { useLayout } from "../layout.ts";
import { useTasks } from "../tasks.ts";
import { useThreadStatus } from "../thread-status.ts";

/**
 * What the open task waits on the user for, from its state and from an
 * `.envrc` that waits for approval or an environment that failed.
 */
function waitingItems(
  task: Task | undefined,
  environment: EnvironmentPhase | undefined,
): number {
  const state = task?.state === "waiting" || task?.state === "review" ? 1 : 0;
  const alert = environment === "approval" || environment === "failed" ? 1 : 0;
  return task === undefined ? 0 : state + alert;
}

/** The environment alert of ADR 0059, which opens the environment view. */
function EnvironmentAlert({
  taskId,
  phase,
}: {
  taskId: string;
  phase: EnvironmentPhase | undefined;
}) {
  if (phase === "approval")
    return (
      <Link
        to="/tasks/$taskId/environment"
        params={{ taskId }}
        className="item attention"
      >
        <Icon name="env" />
        Approve the .envrc
      </Link>
    );
  if (phase === "failed")
    return (
      <Link
        to="/tasks/$taskId/environment"
        params={{ taskId }}
        hash={BUILD_LOG}
        className="item danger"
      >
        <Icon name="env" />
        See why the environment failed
      </Link>
    );
  return null;
}

/**
 * The inspector of ADR 0059 beside the open view, or its 56 px rail. It holds
 * Waiting on you, which becomes Before landing for a task in review, then the
 * Plan, then the context use and cost of ADR 0087. It shows the task state and the
 * environment alert of ADR 0073 until the chat surface supplies approvals,
 * questions and the plan.
 */
export function Inspector() {
  const { inspector, details } = useLayout();
  const { taskId } = useParams({ strict: false });
  const task = useTasks().tasks.get(taskId ?? "");
  const phase = useEnvironment(task?.id).record?.phase;
  const count = waitingItems(task, phase);
  const usage = usageLabel(useThreadStatus(task?.id));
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
            <EnvironmentAlert taskId={task.id} phase={phase} />
          </section>
        ) : (
          <section className="inspector-section" aria-label="Waiting on you">
            <h3>Waiting on you</h3>
            {task?.state === "waiting" && (
              <Link
                to="/tasks/$taskId"
                params={{ taskId: task.id }}
                className="item attention"
              >
                <Icon name="alert" />
                Answer the agent
              </Link>
            )}
            {task !== undefined && (
              <EnvironmentAlert taskId={task.id} phase={phase} />
            )}
            {count === 0 && (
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
        <p className="usage">{usage ?? "No context use or cost yet"}</p>
        {details && (
          <p className="hint">
            {registry.keys("inspector.toggle")} shows or hides the inspector
          </p>
        )}
      </footer>
    </aside>
  );
}
