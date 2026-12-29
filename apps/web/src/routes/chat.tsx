import {
  currentSteps,
  type Plan,
  type PlanStatus,
  type PlanStep,
  planOf,
} from "@angelia/client";
import type {
  Diff,
  Item,
  ItemStatus,
  Task,
  ToolCall,
  Turn,
} from "@angelia/protocol";
import { Icon, type IconName } from "@angelia/ui";
import {
  Fragment,
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";

import { toggleThinking, useThinkingBlocks } from "../chat-settings.ts";
import { registry } from "../commands.ts";
import { useThread, watchThread } from "../threads.ts";
import { ApprovalDock } from "./approval-dock.tsx";
import { FileDiff } from "./file-diff.tsx";

/** Each item status with its icon and words, and its token in the stylesheet. */
const STATUSES: Readonly<
  Record<ItemStatus, { icon: IconName; label: string }>
> = {
  pending: { icon: "dot", label: "Waiting" },
  in_progress: { icon: "run", label: "Running" },
  completed: { icon: "check", label: "Done" },
  failed: { icon: "x", label: "Failed" },
};

/**
 * A card with a one-line head. A card with a body opens and closes from its
 * head, which is a button, so Enter and Space work as they do on any button.
 * It starts as `open` says until the user toggles it, so a card that fails
 * later still opens by itself.
 */
function Card(props: {
  className: string;
  status: ItemStatus;
  /** The parts of the head, which a space separates. */
  head: readonly ReactNode[];
  body?: ReactNode;
  open?: boolean;
  /** An icon in place of the status icon, with the status still read out. */
  icon?: IconName;
}) {
  const [toggled, setToggled] = useState<boolean>();
  const body = useId();
  const open = toggled ?? props.open ?? false;
  const status = STATUSES[props.status];
  const head = (
    <>
      <Icon name={props.icon ?? status.icon} />
      <span className="visually-hidden">{status.label}</span>
      {props.head.map((part, at) => (
        <Fragment key={at}> {part}</Fragment>
      ))}
    </>
  );
  return (
    <div className={`chat-card ${props.className}`} data-status={props.status}>
      {props.body === undefined ? (
        <div className="card-head">{head}</div>
      ) : (
        <>
          <button
            type="button"
            className="card-head"
            aria-expanded={open}
            aria-controls={body}
            onClick={() => setToggled(!open)}
          >
            {head}
            <Icon name={open ? "up" : "down"} />
          </button>
          <div id={body} className="card-body" hidden={!open}>
            {props.body}
          </div>
        </>
      )}
    </div>
  );
}

function ToolCard({ status, call }: { status: ItemStatus; call: ToolCall }) {
  const output = call.output ?? "";
  const exit = call.exit_code ?? 0;
  return (
    <Card
      className="tool-card"
      status={status}
      open={status === "failed"}
      head={[
        <strong>{call.name}</strong>,
        <code className="card-target">{call.title}</code>,
        exit !== 0 && <span className="card-note">exit {exit}</span>,
      ]}
      body={output === "" ? undefined : <pre>{output}</pre>}
    />
  );
}

/** The lines a unified diff adds and removes, without its hunk headers. */
function counts(diff: Diff): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const change of diff.changes)
    for (const line of change.diff.split("\n")) {
      if (line.startsWith("+")) added++;
      else if (line.startsWith("-")) removed++;
    }
  return { added, removed };
}

function DiffCard({ status, diff }: { status: ItemStatus; diff: Diff }) {
  const { added, removed } = counts(diff);
  const kinds = new Set(diff.changes.map((change) => change.change));
  const verb =
    kinds.size === 1 && kinds.has("add")
      ? "Add"
      : kinds.size === 1 && kinds.has("delete")
        ? "Delete"
        : "Edit";
  return (
    <Card
      className="tool-card diff-card"
      status={status}
      open
      head={[
        <strong>{verb}</strong>,
        <code className="card-target">
          {diff.changes.map((change) => change.path).join(", ")}
        </code>,
        <span className="card-added">+{added}</span>,
        <span className="card-removed">−{removed}</span>,
      ]}
      body={
        <>
          {diff.changes.map((change) => (
            <FileDiff key={change.path} change={change} />
          ))}
          {diff.output != null && <p className="card-note">{diff.output}</p>}
        </>
      }
    />
  );
}

/** A plan with more steps than this starts folded to its current steps. */
const LONG_PLAN = 8;

/** Each step status with its icon and the words assistive technology reads. */
const STEPS: Readonly<Record<PlanStatus, { icon: IconName; label: string }>> = {
  pending: { icon: "dot", label: "Pending" },
  in_progress: { icon: "run", label: "In progress" },
  completed: { icon: "check", label: "Done" },
  abandoned: { icon: "x", label: "Abandoned" },
};

function PlanSteps({ steps }: { steps: readonly PlanStep[] }) {
  return (
    <ul className="plan-steps">
      {steps.map((step, at) => (
        <li key={at} data-status={step.status}>
          <Icon name={STEPS[step.status].icon} />
          <span className="visually-hidden">{STEPS[step.status].label} </span>
          <span>
            {step.status === "in_progress"
              ? (step.active_text ?? step.text)
              : step.text}
          </span>
        </li>
      ))}
    </ul>
  );
}

/**
 * The plan as one tree block under ADR 0084, with its steps grouped by phase.
 * A long plan shows only its current steps until the user shows them all.
 */
function PlanCard(props: {
  status: ItemStatus;
  plan: Plan;
  all: boolean;
  onAll: (all: boolean) => void;
}) {
  const { plan, all } = props;
  const count = (status: PlanStatus) =>
    plan.steps.filter((step) => step.status === status).length;
  const long = plan.steps.length > LONG_PLAN;
  const shown = new Set(long && !all ? currentSteps(plan) : plan.steps);
  const phases = plan.phases
    .map((phase) => ({
      ...phase,
      steps: phase.steps.filter((step) => shown.has(step)),
    }))
    .filter((phase) => phase.steps.length > 0);
  const abandoned = count("abandoned");
  return (
    <Card
      className="tool-card plan-card"
      status={props.status}
      icon="todo"
      open
      head={[
        <strong>Plan</strong>,
        <span className="card-target">
          {count("completed")} of {plan.steps.length} done
        </span>,
        abandoned > 0 && (
          <span className="card-note">{abandoned} abandoned</span>
        ),
      ]}
      body={
        <div className="plan-tree">
          {plan.explanation !== undefined && <p>{plan.explanation}</p>}
          {phases.length === 1 && phases[0]?.name === undefined ? (
            <PlanSteps steps={phases[0].steps} />
          ) : (
            <ul className="plan-phases">
              {phases.map((phase, at) => (
                <li key={at}>
                  <span className="plan-phase">
                    {phase.name ?? "Other steps"}
                  </span>
                  <PlanSteps steps={phase.steps} />
                </li>
              ))}
            </ul>
          )}
          {long && (
            <button
              type="button"
              className="secondary plan-more"
              aria-expanded={all}
              onClick={() => props.onAll(!all)}
            >
              {all ? "Show fewer steps" : `Show all ${plan.steps.length} steps`}
            </button>
          )}
        </div>
      }
    />
  );
}

function ThinkingCard({ status, text }: { status: ItemStatus; text: string }) {
  return (
    <Card
      className="thinking-card"
      status={status}
      icon="think"
      head={[
        <strong>Thinking</strong>,
        text === "" && <span className="card-target">redacted</span>,
      ]}
      body={text === "" ? undefined : <p>{text}</p>}
    />
  );
}

/** What every item of the chat reads beside itself. */
interface View {
  thinking: boolean;
  plan: Plan | undefined;
  /** Whether a long plan shows all its steps. */
  allSteps: boolean;
  onAllSteps: (all: boolean) => void;
}

function ItemView({ item, view }: { item: Item; view: View }) {
  const { content, status } = item;
  switch (content.type) {
    case "user_message":
      return (
        <div className="message user-message">
          <Icon name="chev" />
          <p>{content.text}</p>
        </div>
      );
    case "agent_message":
      return <p className="message agent-message">{content.text}</p>;
    case "thinking":
      return view.thinking ? (
        <ThinkingCard status={status} text={content.text} />
      ) : null;
    case "tool_call":
      return <ToolCard status={status} call={content} />;
    case "diff":
      return <DiffCard status={status} diff={content} />;
    case "todo_list":
      // The plan shows once, at its latest revision, under ADR 0084.
      return view.plan?.item === item.id ? (
        <PlanCard
          status={status}
          plan={view.plan}
          all={view.allSteps}
          onAll={view.onAllSteps}
        />
      ) : null;
    case "approval":
      return (
        <Card
          className="tool-card"
          status={status}
          head={[
            <strong>Approval</strong>,
            <code className="card-target">{content.prompt.title}</code>,
            content.decision != null && (
              <span className="card-note">
                {content.prompt.options.find(
                  (option) => option.id === content.decision?.option,
                )?.label ?? content.decision.option}
              </span>
            ),
          ]}
        />
      );
    case "ask_form":
      return (
        <Card
          className="tool-card"
          status={status}
          head={[
            <strong>Question</strong>,
            <span className="card-target">
              {content.questions[0]?.text ?? ""}
            </span>,
          ]}
        />
      );
    default:
      return (
        <Card
          className="tool-card"
          status={status}
          head={[
            <span className="card-target">
              An item this client cannot show
            </span>,
          ]}
        />
      );
  }
}

const TURN_ENDS: Partial<Record<Turn["status"], string>> = {
  in_progress: "Working",
  interrupted: "Interrupted",
  failed: "The turn failed.",
};

function TurnView({ turn, view }: { turn: Turn; view: View }) {
  const end = TURN_ENDS[turn.status];
  return (
    <li className="turn" data-status={turn.status}>
      {(turn.items ?? []).map((item) => (
        <ItemView key={item.id} item={item} view={view} />
      ))}
      {end !== undefined && (
        <p className="turn-end">
          <Icon name={turn.status === "in_progress" ? "run" : "x"} />
          {end} {turn.error}
        </p>
      )}
    </li>
  );
}

/**
 * The chat of a task under ADR 0026, ADR 0077 and ADR 0084. Messages,
 * one-line tool cards with inline diffs, thinking blocks, folded until
 * opened, and the plan as one tree, in the order the agent produced them.
 */
export function Chat({ task }: { task: Task }) {
  const { thread, error } = useThread(task.id);
  const thinking = useThinkingBlocks();
  const plan = useMemo(() => planOf(thread), [thread]);
  const [allSteps, setAllSteps] = useState(false);
  const { id, daemon } = task;

  useEffect(() => watchThread(id, daemon), [id, daemon]);
  useEffect(
    () =>
      registry.register([
        {
          id: "thinking.toggle",
          title: "Show or hide thinking",
          group: "Chat",
          shortcut: "Alt+H",
          run: toggleThinking,
        },
      ]),
    [],
  );

  const turns = thread?.turns ?? [];
  const view: View = {
    thinking,
    plan,
    allSteps,
    onAllSteps: setAllSteps,
  };
  return (
    <section className="chat" aria-label="Chat" data-thinking={thinking}>
      {error !== undefined && (
        <p className="hint">The thread could not be read. {error}</p>
      )}
      {thread === undefined
        ? error === undefined && <p className="hint">Reading the thread</p>
        : turns.length === 0 && <p className="hint">No turns yet.</p>}
      {turns.length > 0 && (
        <ol className="transcript">
          {turns.map((turn) => (
            <TurnView key={turn.id} turn={turn} view={view} />
          ))}
        </ol>
      )}
      <ApprovalDock task={task} thread={thread} />
    </section>
  );
}
