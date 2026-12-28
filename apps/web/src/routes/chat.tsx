import type {
  Diff,
  Item,
  ItemStatus,
  Task,
  TodoList,
  ToolCall,
  Turn,
} from "@angelia/protocol";
import { Icon, type IconName } from "@angelia/ui";
import { Fragment, type ReactNode, useEffect, useId, useState } from "react";

import { toggleThinking, useThinkingBlocks } from "../chat-settings.ts";
import { registry } from "../commands.ts";
import { useThread, watchThread } from "../threads.ts";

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

const LINE_KINDS: Readonly<Record<string, string>> = {
  "+": "added",
  "-": "removed",
  "@": "hunk",
};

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
            <pre key={change.path} aria-label={change.path}>
              {change.diff
                .replace(/\n$/, "")
                .split("\n")
                .map((line, at) => (
                  <span key={at} data-line={LINE_KINDS[line[0] ?? ""]}>
                    {line}
                    {"\n"}
                  </span>
                ))}
            </pre>
          ))}
          {diff.output != null && <p className="card-note">{diff.output}</p>}
        </>
      }
    />
  );
}

function PlanCard({ status, plan }: { status: ItemStatus; plan: TodoList }) {
  const done = plan.entries.filter((e) => e.status === "completed").length;
  return (
    <Card
      className="tool-card"
      status={status}
      head={[
        <strong>Plan</strong>,
        <span className="card-target">
          {done} of {plan.entries.length} done
        </span>,
      ]}
      body={
        <ul className="plan-entries">
          {plan.entries.map((entry, at) => (
            <li key={at} data-status={entry.status}>
              {entry.text}
            </li>
          ))}
        </ul>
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

function ItemView({ item, thinking }: { item: Item; thinking: boolean }) {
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
      return thinking ? (
        <ThinkingCard status={status} text={content.text} />
      ) : null;
    case "tool_call":
      return <ToolCard status={status} call={content} />;
    case "diff":
      return <DiffCard status={status} diff={content} />;
    case "todo_list":
      return <PlanCard status={status} plan={content} />;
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

function TurnView({ turn, thinking }: { turn: Turn; thinking: boolean }) {
  const end = TURN_ENDS[turn.status];
  return (
    <li className="turn" data-status={turn.status}>
      {(turn.items ?? []).map((item) => (
        <ItemView key={item.id} item={item} thinking={thinking} />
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
 * The chat of a task under ADR 0026 and ADR 0077. Messages, one-line tool
 * cards and thinking blocks, folded until opened, in the order the agent
 * produced them.
 */
export function Chat({ task }: { task: Task }) {
  const { thread, error } = useThread(task.id);
  const thinking = useThinkingBlocks();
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
            <TurnView key={turn.id} turn={turn} thinking={thinking} />
          ))}
        </ol>
      )}
    </section>
  );
}
