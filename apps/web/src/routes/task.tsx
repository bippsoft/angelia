import { Icon } from "@angelia/ui";
import { useParams } from "@tanstack/react-router";
import { useEffect } from "react";

import { openTask, TASK_STATES, useTasks } from "../tasks.ts";
import { Preparation } from "./preparation.tsx";

/**
 * One task's fields and, for a task created on this page, its
 * preparation, until the chat surface takes this view over. The center
 * header names the task and its state.
 */
export function TaskPage() {
  const view = useTasks();
  const { taskId } = useParams({ strict: false });

  useEffect(() => {
    openTask(taskId);
    return () => openTask(undefined);
  }, [taskId]);

  const task = taskId === undefined ? undefined : view.tasks.get(taskId);
  if (task === undefined)
    return (
      <section className="task-page" aria-label="Session">
        {view.listed && (
          <p className="hint">The coordinator has no task {taskId}.</p>
        )}
      </section>
    );

  const state = TASK_STATES[task.state];
  const changed = new Date(task.updated_at);
  return (
    <section className="task-page" aria-label="Session">
      <Preparation taskId={task.id} />
      <dl>
        <dt>State</dt>
        <dd data-state={task.state}>
          <Icon name={state.icon} /> {state.label}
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
