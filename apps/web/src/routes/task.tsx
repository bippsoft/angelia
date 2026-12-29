import { Icon } from "@angelia/ui";
import { useParams } from "@tanstack/react-router";
import { useEffect } from "react";

import { useLayout } from "../layout.ts";
import { openTask, TASK_STATES, useTasks } from "../tasks.ts";
import { Chat } from "./chat.tsx";
import { Composer } from "./composer.tsx";
import { LandingStopped } from "./landing-stopped.tsx";
import { Preparation } from "./preparation.tsx";

/**
 * One task's chat and, for a task created on this page, its preparation
 * above it. The center header names the task and its state, details mode
 * adds the task's fields below the chat, and the composer of ADR 0087 stays
 * at the foot of the view.
 */
export function TaskPage() {
  const view = useTasks();
  const { details } = useLayout();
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
      <LandingStopped task={task} />
      <Chat task={task} />
      {details && (
        <dl aria-label="Task">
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
      )}
      <Composer key={task.id} task={task} />
    </section>
  );
}
