import { environmentLabel, usageLabel } from "@angelia/client";
import { Icon } from "@angelia/ui";
import { Link, useParams } from "@tanstack/react-router";

import { useAppearance } from "../appearance.ts";
import { registry } from "../commands.ts";
import { BUILD_LOG, useEnvironment } from "../environments.ts";
import { useLayout } from "../layout.ts";
import { useTasks } from "../tasks.ts";
import { useThreadStatus } from "../thread-status.ts";

/**
 * The environment segment of the status line under ADR 0073. It opens the
 * environment view, and a failed environment opens it at the build log.
 */
function EnvironmentSegment({ taskId }: { taskId: string }) {
  const { record } = useEnvironment(taskId);
  const label =
    record === undefined ? "not resolved here" : environmentLabel(record);
  return (
    <Link
      to="/tasks/$taskId/environment"
      params={{ taskId }}
      hash={record?.phase === "failed" ? BUILD_LOG : undefined}
      className="segment environment-segment"
      data-phase={record?.phase}
      aria-label={`Environment, ${label}`}
      title={
        record?.phase === "failed"
          ? "Open the build log"
          : "Open the environment"
      }
    >
      <Icon name="env" />
      {label}
    </Link>
  );
}

/**
 * The status line below the open view under ADR 0059 and ADR 0087. It names
 * the model of the latest turn, or the task's agent until a turn reports
 * one, then the environment. While the inspector is a rail, context use and
 * cost move here from its footer. A task carries no branch or change id,
 * and its git workspace is detached under ADR 0057, so no segment shows one
 * until the protocol reports it.
 */
export function StatusLine() {
  const { taskId } = useParams({ strict: false });
  const task = useTasks().tasks.get(taskId ?? "");
  const status = useThreadStatus(task?.id);
  const { theme } = useAppearance();
  const { details, inspector } = useLayout();
  const usage = usageLabel(status);
  return (
    <footer className="status-line">
      {task !== undefined && (
        <span
          className="segment current"
          title={
            status.model === undefined ? "Agent" : `Model of ${task.agent}`
          }
          data-segment="model"
        >
          <Icon name="bot" />
          {status.model ?? task.agent}
        </span>
      )}
      {task !== undefined && <EnvironmentSegment taskId={task.id} />}
      {task !== undefined && !inspector && usage !== undefined && (
        <span className="segment" data-segment="usage">
          {usage}
        </span>
      )}
      {details && (
        <span className="segment">
          {registry.keys("palette.open")} commands ·{" "}
          {registry.keys("inspector.toggle")} inspector ·{" "}
          {registry.keys("details.toggle")} details
        </span>
      )}
      <button
        type="button"
        className="segment end"
        title="Next theme"
        aria-keyshortcuts={registry.ariaKeys("theme.next")}
        onClick={() => registry.run("theme.next")}
      >
        <span className="swatch" aria-hidden="true" />
        {theme.name}
      </button>
    </footer>
  );
}
