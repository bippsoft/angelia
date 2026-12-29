// The status of the open task's thread under ADR 0087, which the status
// line, the inspector footer and the composer read. It changes with every
// turn notification, and a task whose page is closed has no thread.
import { type ThreadStatus, threadStatus } from "@angelia/client";
import { useMemo } from "react";

import { useThread } from "./threads.ts";

export function useThreadStatus(taskId: string | undefined): ThreadStatus {
  const { thread } = useThread(taskId ?? "");
  return useMemo(() => threadStatus(thread), [thread]);
}
