import { needsUser } from "@angelia/client";
import { Icon } from "@angelia/ui";
import { Link, useParams } from "@tanstack/react-router";
import { type ReactNode, useMemo } from "react";

import { registry } from "../commands.ts";
import { useLayout } from "../layout.ts";
import { repositoryName, useOffers } from "../new-task.ts";
import { isUnread, sidebarTasks, TASK_STATES, useTasks } from "../tasks.ts";

function newTaskTitle(): string {
  const keys = registry.keys("task.new");
  return keys === undefined ? "New task" : `New task (${keys})`;
}

/** The session column of ADR 0058 and ADR 0059, one row per task that is not archived. */
export function Sidebar({ footer }: { footer: ReactNode }) {
  const view = useTasks();
  const { details } = useLayout();
  const offers = useOffers();
  const tasks = useMemo(() => sidebarTasks(view.tasks), [view.tasks]);
  const { taskId } = useParams({ strict: false });
  const waiting = tasks.filter((task) => needsUser(task.state)).length;

  return (
    <nav className="column sessions" aria-label="Sessions">
      <header className="column-header">
        <h2>
          Sessions
          {waiting > 0 && (
            <span className="count">
              {waiting}
              <span className="visually-hidden"> waiting on you</span>
            </span>
          )}
        </h2>
        <Link
          to="/new"
          className="icon-button"
          aria-label="New task"
          title={newTaskTitle()}
          aria-keyshortcuts={registry.ariaKeys("task.new")}
        >
          <Icon name="plus" />
        </Link>
      </header>
      <div className="column-body">
        {view.error !== undefined && (
          <p role="alert" className="error padded">
            The sessions were not listed. {view.error}
          </p>
        )}
        {tasks.length === 0 ? (
          <p className="hint padded">
            {view.listed ? "No sessions" : "Listing"}
          </p>
        ) : (
          <ul>
            {tasks.map((task) => {
              const state = TASK_STATES[task.state];
              return (
                <li key={task.id}>
                  <Link
                    to="/tasks/$taskId"
                    params={{ taskId: task.id }}
                    className="task-row"
                    data-state={task.state}
                    data-attention={needsUser(task.state) ? "" : undefined}
                    aria-current={task.id === taskId ? "page" : undefined}
                  >
                    <Icon name={state.icon} />
                    <span className="task-text">
                      <span className="task-name">
                        {repositoryName(offers, task.daemon, task.repository)}
                      </span>
                      {details ? (
                        <span className="task-meta">
                          {task.agent} ·{" "}
                          <span className="task-state">{state.label}</span>
                        </span>
                      ) : (
                        <span className="visually-hidden">{state.label}</span>
                      )}
                    </span>
                    {isUnread(view, task) && (
                      <span className="unread" title="Changed since opened">
                        <span className="visually-hidden">unread</span>
                      </span>
                    )}
                  </Link>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      {footer}
    </nav>
  );
}
