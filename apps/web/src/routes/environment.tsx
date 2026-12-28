import {
  type EnvironmentPhase,
  type EnvironmentRecord,
  PHASE_LABELS,
  SOURCE_DESCRIPTIONS,
  SOURCE_ORDER,
} from "@angelia/client";
import type { EnvironmentSource, Task } from "@angelia/protocol";
import { Icon, type IconName } from "@angelia/ui";
import { useLocation, useParams } from "@tanstack/react-router";
import { useEffect, useRef } from "react";

import {
  approveTaskEnvrc,
  BUILD_LOG,
  resolveTaskEnvironment,
  useEnvironment,
} from "../environments.ts";
import { useLayout } from "../layout.ts";
import {
  approveAndContinue,
  retryPreparation,
  usePreparation,
} from "../new-task.ts";
import { openTask, useTasks } from "../tasks.ts";

const SOURCE_NAMES: Readonly<Record<EnvironmentSource, string>> = {
  envrc: ".envrc",
  flake: "Flake devShell",
  devenv: "devenv.nix",
  fallback: "Generated fallback",
};

/** The icon of the taken source in each phase. */
const PHASE_ICONS: Readonly<Record<EnvironmentPhase, IconName>> = {
  building: "run",
  ready: "check",
  approval: "alert",
  failed: "x",
};

/**
 * What each source in the order of ADR 0018 was for the task, given the one
 * the daemon took. A source before it was not present, since the daemon
 * takes the first one a workspace has, and a source after it was not
 * reached. The one it took reads as its phase.
 */
function sourceRole(
  source: EnvironmentSource,
  record: EnvironmentRecord & { source: EnvironmentSource },
): string {
  const at = SOURCE_ORDER.indexOf(source);
  const usedAt = SOURCE_ORDER.indexOf(record.source);
  if (at === usedAt)
    return record.phase === "ready" ? "in use" : PHASE_LABELS[record.phase];
  return at < usedAt ? "not present" : "not reached";
}

function seconds(ms: number): string {
  return ms < 1000
    ? `${ms} ms`
    : `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
}

/** Whether the task's agent runs, which refuses a new resolution under ADR 0065. */
function agentRuns(task: Task): boolean {
  return task.state === "running" || task.state === "waiting";
}

/**
 * The environment of one task under ADR 0073, after the Env mockup. It
 * shows the source, the build facts, the last lines of a build, and an
 * `.envrc` that waits for approval with the button that approves it.
 */
export function EnvironmentPage() {
  const { taskId } = useParams({ strict: false });
  const tasks = useTasks();
  const view = useEnvironment(taskId);
  const preparation = usePreparation(taskId);
  const { details } = useLayout();
  const hash = useLocation({ select: (location) => location.hash });
  const log = useRef<HTMLPreElement>(null);

  useEffect(() => {
    openTask(taskId);
    return () => openTask(undefined);
  }, [taskId]);

  const record = view.record;
  const shown = record !== undefined && record.log.length > 0;
  // A link to the build log lands on it once the log is drawn.
  useEffect(() => {
    if (hash === BUILD_LOG && shown) {
      log.current?.scrollIntoView({ block: "nearest" });
      log.current?.focus();
    }
  }, [hash, shown]);

  const task = taskId === undefined ? undefined : tasks.tasks.get(taskId);
  if (task === undefined)
    return (
      <section className="environment" aria-label="Environment">
        {tasks.listed && (
          <p className="hint">The coordinator has no task {taskId}.</p>
        )}
      </section>
    );

  // While the preparation of ADR 0068 waits on this `.envrc`, approving it
  // here continues that flow, so the agent still starts afterwards.
  const preparing = preparation?.steps.environment.status === "approval";
  const stopped = preparation?.steps.environment.status === "failed";
  const busy = view.busy || preparation?.busy === true;
  const blocked = agentRuns(task);
  const flake = record?.environment?.flake ?? undefined;
  const lock = flake?.lock ?? undefined;

  return (
    <section
      className="environment"
      data-phase={record?.phase}
      aria-labelledby="environment-title"
    >
      <div className="toolbar">
        <h2 id="environment-title">
          <Icon name="env" />
          Environment{" "}
          {record !== undefined && (
            <span className="phase" data-phase={record.phase}>
              {PHASE_LABELS[record.phase]}
            </span>
          )}
        </h2>
        <div className="toolbar-actions">
          <button
            type="button"
            className="secondary"
            disabled={busy || blocked || task.workspace === undefined}
            onClick={() =>
              stopped
                ? retryPreparation(task.id)
                : void resolveTaskEnvironment(task, false)
            }
          >
            <Icon name="reload" />
            {record === undefined ? "Resolve" : "Resolve again"}
          </button>
          {(record?.source === "flake" || record?.source === "fallback") && (
            <button
              type="button"
              className="secondary"
              disabled={busy || blocked}
              onClick={() => void resolveTaskEnvironment(task, true)}
            >
              <Icon name="env" />
              Rebuild
            </button>
          )}
        </div>
      </div>
      <div className="environment-body">
        {blocked && (
          <p className="hint">
            The agent runs, so the daemon refuses to resolve the environment
            again until it stops.
          </p>
        )}
        {task.workspace === undefined && (
          <p className="hint">
            The task has no workspace yet, so it has no environment.
          </p>
        )}
        {view.error !== undefined && (
          <p role="alert" className="error">
            {view.error}
          </p>
        )}
        {preparation?.approvalError !== undefined && (
          <p role="alert" className="error">
            The approval failed. {preparation.approvalError}
          </p>
        )}

        {record === undefined && task.workspace !== undefined && (
          <p className="hint">
            This page has not seen the environment of this task since it loaded.
            Resolve asks the daemon for it.
          </p>
        )}

        {record?.phase === "approval" && record.approval !== undefined && (
          <section className="panel alert" aria-labelledby="envrc-title">
            <h3 id="envrc-title">
              <Icon name="alert" />
              The .envrc needs your approval
            </h3>
            <p>
              An .envrc runs arbitrary shell. The daemon loads this exact
              content only after you approve it, and the agent waits until then.
            </p>
            <dl className="facts">
              <dt>File</dt>
              <dd>
                <code>{record.approval.path}</code>
              </dd>
              <dt>SHA-256</dt>
              <dd>
                <code>{record.approval.sha256}</code>
              </dd>
            </dl>
            <pre aria-label={record.approval.path}>
              {record.approval.content}
            </pre>
            <div className="actions">
              <button
                type="button"
                disabled={busy}
                onClick={() =>
                  void (preparing
                    ? approveAndContinue(task.id)
                    : approveTaskEnvrc(task))
                }
              >
                <Icon name="check" />
                Approve this .envrc
              </button>
            </div>
          </section>
        )}

        {record?.phase === "failed" && (
          <section
            className="panel failure"
            aria-labelledby="failure-title"
            role="alert"
          >
            <h3 id="failure-title">
              <Icon name="x" />
              The environment failed
            </h3>
            <p>{record.error ?? "The daemon gave no reason."}</p>
          </section>
        )}

        {record !== undefined && <Source record={record} />}

        {record?.phase === "ready" && record.environment !== undefined && (
          <section className="panel" aria-labelledby="facts-title">
            <h3 id="facts-title">Build</h3>
            <dl className="facts">
              {flake !== undefined && (
                <>
                  <dt>Shell</dt>
                  <dd>
                    <code>{flake.shell}</code>
                  </dd>
                  <dt>Build time</dt>
                  <dd>
                    {seconds(flake.build_ms)}
                    {flake.cache_hit && ", when the cache was filled"}
                  </dd>
                  <dt>Cache</dt>
                  <dd>
                    {flake.cache_hit
                      ? "Hit, so nothing was evaluated"
                      : record.source === "flake" && lock === undefined
                        ? "Not cached, since git tracks no flake.lock"
                        : "Miss, so the shell was built"}
                  </dd>
                  {record.source === "flake" && (
                    <>
                      <dt>flake.lock</dt>
                      <dd data-drift={flake.lock_drift ? "" : undefined}>
                        {flake.lock_drift
                          ? "Changed since the task base"
                          : "No drift since the task base"}
                        {details && lock !== undefined && (
                          <>
                            {" · "}
                            <code>{lock.slice(0, 12)}</code>
                          </>
                        )}
                      </dd>
                    </>
                  )}
                </>
              )}
              <dt>Variables</dt>
              <dd>
                Sets {record.environment.set.length}, removes{" "}
                {record.environment.unset.length}
                {details && record.environment.set.length > 0 && (
                  <>
                    {" · "}
                    <code>{record.environment.set.join(" ")}</code>
                  </>
                )}
              </dd>
            </dl>
          </section>
        )}

        {record !== undefined &&
          (record.log.length > 0 || record.phase === "failed") && (
            <section className="panel" aria-labelledby="log-title">
              <h3 id="log-title">Build log</h3>
              {record.log.length > 0 ? (
                <pre
                  ref={log}
                  id={BUILD_LOG}
                  tabIndex={-1}
                  aria-labelledby="log-title"
                >
                  {record.log.join("\n")}
                </pre>
              ) : (
                <p id={BUILD_LOG} className="hint">
                  The daemon sent no build output for this failure.
                </p>
              )}
            </section>
          )}
      </div>
    </section>
  );
}

function Source({ record }: { record: EnvironmentRecord }) {
  const { source: used } = record;
  return (
    <section className="panel" aria-labelledby="source-title">
      <h3 id="source-title">Source</h3>
      {used === undefined ? (
        <p className="hint">The daemon did not name the source.</p>
      ) : (
        <>
          {record.phase === "ready" && <p>{SOURCE_DESCRIPTIONS[used]}.</p>}
          <ul className="sources">
            {SOURCE_ORDER.map((source) => {
              const taken = source === used;
              return (
                <li
                  key={source}
                  data-source={source}
                  aria-current={taken ? "true" : undefined}
                >
                  <Icon name={taken ? PHASE_ICONS[record.phase] : "dot"} />
                  <span>{SOURCE_NAMES[source]}</span>
                  <span className="hint">
                    {sourceRole(source, { ...record, source: used })}
                  </span>
                </li>
              );
            })}
          </ul>
        </>
      )}
    </section>
  );
}
