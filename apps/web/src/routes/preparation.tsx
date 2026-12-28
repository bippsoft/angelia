import { type Step, STEPS, type StepState } from "@angelia/client";
import type { TaskId } from "@angelia/protocol";
import { Icon, type IconName } from "@angelia/ui";
import { Link } from "@tanstack/react-router";
import { useEffect, useRef } from "react";

import { BUILD_LOG } from "../environments.ts";
import {
  approveAndContinue,
  type PreparationView,
  retryPreparation,
  usePreparation,
} from "../new-task.ts";

const TITLES: Record<Step, string> = {
  workspace: "Workspace",
  environment: "Environment",
  agent: "Agent",
};

const RUNNING: Record<Step, string> = {
  workspace: "Making the workspace",
  environment: "Preparing the environment",
  agent: "Sending the prompt",
};

const ICONS: Record<StepState["status"], IconName> = {
  pending: "dot",
  running: "run",
  done: "check",
  failed: "x",
  approval: "alert",
};

function describe(step: Step, state: StepState, view: PreparationView): string {
  switch (state.status) {
    case "pending":
      return "Waiting";
    case "running":
      if (step === "environment" && view.build?.state === "building")
        return `Building ${view.build.shell}`;
      return RUNNING[step];
    case "done":
      return state.detail;
    case "failed":
      return state.message;
    case "approval":
      return `Approve ${state.request.path} to load it`;
  }
}

/**
 * The preparation of a task created on this page, under ADR 0068. Each step
 * shows its state, the environment step shows the build's last lines and an
 * `.envrc` that waits for approval, and a stopped step can run again.
 */
export function Preparation({ taskId }: { taskId: TaskId }) {
  const view = usePreparation(taskId);
  const action = useRef<HTMLButtonElement>(null);
  const section = useRef<HTMLElement>(null);
  const shown = view !== undefined;
  const stopped =
    view === undefined || view.busy
      ? undefined
      : STEPS.find((step) => {
          const { status } = view.steps[step];
          return status === "failed" || status === "approval";
        });

  // The panel takes focus when the page opens on it after the form, so the
  // steps are read out and Tab continues from here.
  useEffect(() => {
    if (shown && document.activeElement === document.body)
      section.current?.focus();
  }, [shown]);

  // The button that continues the flow takes focus when it appears, while
  // focus is on the page or in this panel.
  useEffect(() => {
    const active = document.activeElement;
    const here =
      active === null ||
      active === document.body ||
      section.current?.contains(active) === true;
    if (stopped !== undefined && here) action.current?.focus();
  }, [stopped]);

  if (view === undefined) return null;
  const environment = view.steps.environment;
  const log = environment.status === "running" ? (view.build?.log ?? []) : [];

  return (
    <section
      ref={section}
      tabIndex={-1}
      className="panel preparation"
      aria-labelledby="preparation-title"
    >
      <h3 id="preparation-title">Preparation</h3>
      <ol aria-live="polite">
        {STEPS.map((step) => {
          const state = view.steps[step];
          return (
            <li key={step} data-status={state.status}>
              <Icon name={ICONS[state.status]} />
              <span className="step-title">{TITLES[step]}</span>
              <span className="step-detail">{describe(step, state, view)}</span>
            </li>
          );
        })}
      </ol>
      {log.length > 0 && (
        <pre className="build-log" aria-label="Build output">
          {log.join("\n")}
        </pre>
      )}
      {environment.status === "approval" && (
        <div className="envrc">
          <pre aria-label={environment.request.path}>
            {environment.request.content}
          </pre>
          {view.approvalError !== undefined && (
            <p role="alert" className="error">
              The approval failed. {view.approvalError}
            </p>
          )}
          <button
            ref={stopped === "environment" ? action : undefined}
            type="button"
            onClick={() => void approveAndContinue(taskId)}
          >
            <Icon name="check" />
            Approve and continue
          </button>
        </div>
      )}
      {environment.status === "failed" &&
        view.environment?.kind === "refused" && (
          <Link
            to="/tasks/$taskId/environment"
            params={{ taskId }}
            hash={BUILD_LOG}
          >
            Open the environment and its build log
          </Link>
        )}
      {stopped !== undefined && view.steps[stopped].status === "failed" && (
        <button
          ref={action}
          type="button"
          className="icon-button"
          onClick={() => retryPreparation(taskId)}
        >
          <Icon name="reload" />
          Try {TITLES[stopped].toLowerCase()} again
        </button>
      )}
    </section>
  );
}
