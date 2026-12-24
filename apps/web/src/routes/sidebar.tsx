import { needsUser } from "@angelia/client";
import type { Task } from "@angelia/protocol";
import { Link, useParams, useRouter } from "@tanstack/react-router";
import { useEffect, useMemo } from "react";

import { useGlyphs } from "../appearance.ts";
import { registry } from "../commands.ts";
import {
  currentTasks,
  isUnread,
  openTaskId,
  sidebarTasks,
  TASK_STATES,
  useTasks,
} from "../tasks.ts";

/** The session sidebar of ADR 0058, one row per task that is not archived. */
export function Sidebar() {
  const glyphs = useGlyphs();
  const view = useTasks();
  const tasks = useMemo(() => sidebarTasks(view.tasks), [view.tasks]);
  const { taskId } = useParams({ strict: false });
  const router = useRouter();
  const waiting = tasks.filter((task) => needsUser(task.state)).length;

  // The commands read the tasks when they run, so they register once and
  // keep their place in the shortcut list.
  useEffect(() => {
    const listed = () => sidebarTasks(currentTasks().tasks);
    const at = (list: Task[]) => list.findIndex((t) => t.id === openTaskId());
    const go = (task: Task | undefined) => {
      if (task !== undefined)
        void router.navigate({
          to: "/tasks/$taskId",
          params: { taskId: task.id },
        });
    };
    return registry.register([
      {
        id: "sidebar.next",
        title: "Next session",
        group: "Sidebar",
        shortcut: "Alt+J",
        enabled: () => {
          const list = listed();
          return at(list) < list.length - 1;
        },
        run: () => {
          const list = listed();
          go(list[at(list) + 1]);
        },
      },
      {
        id: "sidebar.previous",
        title: "Previous session",
        group: "Sidebar",
        shortcut: "Alt+K",
        enabled: () => {
          const list = listed();
          return list.length > 0 && at(list) !== 0;
        },
        run: () => {
          const list = listed();
          const index = at(list);
          go(list[index === -1 ? list.length - 1 : index - 1]);
        },
      },
      {
        id: "sidebar.attention",
        title: "Next session that needs you",
        group: "Sidebar",
        shortcut: "Alt+A",
        enabled: () => listed().some((task) => needsUser(task.state)),
        run: () => {
          const list = listed();
          const index = at(list);
          for (let step = 1; step <= list.length; step++) {
            const task = list[(index + step) % list.length];
            if (needsUser(task.state)) return go(task);
          }
        },
      },
    ]);
  }, [router]);

  return (
    <nav className="sidebar" aria-label="Sessions">
      <h2>
        Sessions
        {waiting > 0 && (
          <span className="attention-count">{waiting} waiting on you</span>
        )}
      </h2>
      {view.error !== undefined && (
        <p role="alert" className="error">
          The sessions were not listed. {view.error}
        </p>
      )}
      {tasks.length === 0 ? (
        <p className="hint">{view.listed ? "No sessions" : "Listing"}</p>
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
                  <span className="glyph" aria-hidden="true">
                    {glyphs[state.glyph]}
                  </span>
                  <span className="task-name">{task.repository}</span>
                  {isUnread(view, task) && (
                    <span className="unread" title="Changed since opened">
                      <span aria-hidden="true">{glyphs.unread}</span>
                      <span className="visually-hidden">unread</span>
                    </span>
                  )}
                  <span className="task-meta">
                    {task.agent}{" "}
                    <span aria-hidden="true">{glyphs.separator}</span>{" "}
                    <span className="task-state">{state.label}</span>
                  </span>
                </Link>
              </li>
            );
          })}
        </ul>
      )}
    </nav>
  );
}
