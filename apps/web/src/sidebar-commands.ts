// The commands of the session sidebar under ADR 0058. A session needs the
// user while its task waits on them or its .envrc waits for approval, as
// ADR 0073 adds.
import type { Task } from "@angelia/protocol";
import { useRouter } from "@tanstack/react-router";
import { useEffect } from "react";

import { registry } from "./commands.ts";
import { currentEnvironments, taskNeedsUser } from "./environments.ts";
import { currentTasks, openTaskId, sidebarTasks } from "./tasks.ts";

/**
 * The commands of the session sidebar. The shell registers them, so they stay
 * while Settings replaces the list. They read the tasks when they run, so
 * they register once and keep their place in the shortcut list.
 */
export function useSidebarCommands(): void {
  const router = useRouter();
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
        enabled: () =>
          listed().some((task) => taskNeedsUser(task, currentEnvironments())),
        run: () => {
          const list = listed();
          const index = at(list);
          for (let step = 1; step <= list.length; step++) {
            const task = list[(index + step) % list.length];
            if (taskNeedsUser(task, currentEnvironments())) return go(task);
          }
        },
      },
    ]);
  }, [router]);
}
