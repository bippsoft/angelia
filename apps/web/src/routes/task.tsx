import { useParams } from "@tanstack/react-router";
import { useEffect } from "react";

import { useGlyphs } from "../appearance.ts";
import { openTask, TASK_STATES, useTasks } from "../tasks.ts";

/** One task's fields, until the chat surface takes this screen over. */
export function TaskPage() {
  const glyphs = useGlyphs();
  const view = useTasks();
  const { taskId } = useParams({ strict: false });

  useEffect(() => {
    openTask(taskId);
    return () => openTask(undefined);
  }, [taskId]);

  const task = taskId === undefined ? undefined : view.tasks.get(taskId);
  if (task === undefined)
    return (
      <section className="task-page">
        <h2>{view.listed ? "No such session" : "Listing sessions"}</h2>
        {view.listed && (
          <p className="hint">The coordinator has no task {taskId}.</p>
        )}
      </section>
    );

  const state = TASK_STATES[task.state];
  const changed = new Date(task.updated_at);
  return (
    <section className="task-page">
      <h2>{task.repository}</h2>
      <dl>
        <dt>State</dt>
        <dd data-state={task.state}>
          <span className="glyph" aria-hidden="true">
            {glyphs[state.glyph]}
          </span>{" "}
          {state.label}
        </dd>
        <dt>Agent</dt>
        <dd>{task.agent}</dd>
        <dt>Daemon</dt>
        <dd>{task.daemon}</dd>
        <dt>Workspace</dt>
        <dd>{task.workspace ?? "Not made yet"}</dd>
        <dt>Revision</dt>
        <dd>{task.revision}</dd>
        <dt>Changed</dt>
        <dd>
          <time dateTime={changed.toISOString()}>
            {changed.toLocaleString()}
          </time>
        </dd>
        <dt>Task</dt>
        <dd>
          <code>{task.id}</code>
        </dd>
      </dl>
    </section>
  );
}
