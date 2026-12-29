import {
  answerOption,
  answersOf,
  describeScope,
  draftOf,
  hasOther,
  isRecommended,
  nextScope,
  ONCE,
  otherOptions,
  pick,
  type QuestionDraft,
  type ScopeSelection,
  scopeOf,
  scopeTargets,
  takesText,
  targetLabel,
} from "@angelia/client";
import type {
  ApprovalOption,
  ApprovalParams,
  AskParams,
  Question,
  Task,
  Thread,
} from "@angelia/protocol";
import { Icon, useCommands } from "@angelia/ui";
import { useEffect, useId, useRef, useState } from "react";

import {
  answerApproval,
  answerAsk,
  useWaiting,
  type Waiting,
} from "../approvals.ts";
import { registry } from "../commands.ts";
import { useConnectionState } from "../connection.ts";
import { useLayout } from "../layout.ts";

const GROUP = "Approvals and questions";

/** Whether the thread still shows the request's item as waiting. */
function stillPending(thread: Thread | undefined, waiting: Waiting): boolean {
  for (const turn of thread?.turns ?? [])
    for (const item of turn.items ?? [])
      if (item.id === waiting.item) return item.status === "pending";
  return true;
}

/** The key hints of details mode, for the commands this card registered. */
function Hints({ ids }: { ids: readonly [string, string][] }) {
  const { details } = useLayout();
  if (!details) return null;
  const hints = ids.flatMap(([id, words]) => {
    const keys = registry.keys(id);
    return keys === undefined ? [] : [`${keys} ${words}`];
  });
  return hints.length === 0 ? null : (
    <p className="dock-hint">{hints.join(" · ")}</p>
  );
}

function ApprovalCard(props: {
  task: Task;
  params: ApprovalParams;
  primary: boolean;
  connected: boolean;
}) {
  const { task, params, primary, connected } = props;
  const { prompt } = params;
  const [selection, setSelection] = useState<ScopeSelection>(ONCE);
  // The card names its shortcuts once its commands have registered.
  useCommands(registry);
  const title = useId();
  const name = useId();
  const scope = scopeOf(prompt, selection);
  const targets = scopeTargets(prompt);
  const chosen = targets.find((target) => target.key === selection.target);
  const approve = answerOption(prompt, "allow");
  const deny = answerOption(prompt, "reject");
  const answer = (option: ApprovalOption | undefined) => {
    if (option === undefined || !connected) return;
    answerApproval(task.id, params.item, { option: option.id, scope });
  };

  // The commands read the card as it is now, while they stay registered for
  // as long as the card is the first approval of the dock.
  const next = () => setSelection(nextScope(prompt, selection));
  const latest = useRef({ answer, approve, deny, connected, next });
  useEffect(() => {
    latest.current = { answer, approve, deny, connected, next };
  });
  useEffect(() => {
    if (!primary) return undefined;
    const current = () => latest.current;
    return registry.register([
      {
        id: "approval.approve",
        title: "Approve the waiting call",
        group: GROUP,
        shortcut: "Alt+Y",
        enabled: () => current().connected && current().approve !== undefined,
        run: () => current().answer(current().approve),
      },
      {
        id: "approval.deny",
        title: "Deny the waiting call",
        group: GROUP,
        shortcut: "Alt+X",
        enabled: () => current().connected && current().deny !== undefined,
        run: () => current().answer(current().deny),
      },
      {
        id: "approval.scope.next",
        title: "Choose the next scope of the answer",
        group: GROUP,
        shortcut: "Alt+O",
        run: () => current().next(),
      },
    ]);
  }, [primary]);

  return (
    <section className="dock-card approval-card" aria-labelledby={title}>
      <header className="dock-head">
        <Icon name="alert" />
        <span id={title} className="dock-title">
          Approval needed
        </span>
        <strong>{prompt.tool}</strong>
      </header>
      <div className="dock-body">
        {prompt.reason != null && prompt.reason !== "" && (
          <p className="dock-reason">{prompt.reason}</p>
        )}
        <pre className="approval-call" aria-label="Call">
          {prompt.title}
        </pre>
        {targets.length > 0 && (
          <fieldset className="approval-scope">
            <legend>Applies to</legend>
            <label className="scope-choice">
              <input
                type="radio"
                name={name}
                checked={scope.type === "once"}
                onChange={() => setSelection(ONCE)}
              />
              Once
            </label>
            {targets.map((target) => {
              const { label, path } = targetLabel(target.target);
              return (
                <label key={target.key} className="scope-choice">
                  <input
                    type="radio"
                    name={name}
                    checked={selection.target === target.key}
                    onChange={() =>
                      setSelection({
                        target: target.key,
                        remember: selection.remember,
                      })
                    }
                  />
                  {label}
                  {path !== undefined && (
                    <>
                      {" "}
                      <code>{path}</code>
                    </>
                  )}
                </label>
              );
            })}
            <label className="scope-choice remember">
              <input
                type="checkbox"
                checked={scope.type === "repository"}
                disabled={
                  chosen?.task === undefined || chosen.repository === undefined
                }
                onChange={(event) =>
                  setSelection({
                    target: selection.target,
                    remember: event.target.checked,
                  })
                }
              />
              Remember in this repository
            </label>
          </fieldset>
        )}
        <p className="dock-note">{describeScope(scope)}</p>
        <div className="dock-actions">
          {approve !== undefined && (
            <button
              type="button"
              disabled={!connected}
              aria-keyshortcuts={
                primary ? registry.ariaKeys("approval.approve") : undefined
              }
              onClick={() => answer(approve)}
            >
              <Icon name="check" />
              Approve
            </button>
          )}
          {deny !== undefined && (
            <button
              type="button"
              className="secondary deny"
              disabled={!connected}
              aria-keyshortcuts={
                primary ? registry.ariaKeys("approval.deny") : undefined
              }
              onClick={() => answer(deny)}
            >
              <Icon name="x" />
              Deny
            </button>
          )}
          {otherOptions(prompt).map((option) => (
            <button
              key={option.id}
              type="button"
              className="secondary"
              disabled={!connected}
              onClick={() => answer(option)}
            >
              {option.label}
            </button>
          ))}
        </div>
        {primary && (
          <Hints
            ids={[
              ["approval.approve", "approve"],
              ["approval.deny", "deny"],
              ["approval.scope.next", "next scope"],
            ]}
          />
        )}
      </div>
    </section>
  );
}

function QuestionField(props: {
  question: Question;
  draft: QuestionDraft;
  onChange: (draft: QuestionDraft) => void;
}) {
  const { question, draft, onChange } = props;
  const name = useId();
  const choices = question.choices ?? [];
  const multiple = question.multiple === true;
  return (
    <fieldset className="question">
      <legend>
        {question.header != null && question.header !== "" && (
          <span className="question-header">{question.header}</span>
        )}
        {question.header != null && question.header !== "" && " "}
        {question.text}
      </legend>
      {choices.length > 0 && (
        <div className="question-choices">
          {choices.map((choice) => (
            <label key={choice.id} className="question-choice">
              <input
                type={multiple ? "checkbox" : "radio"}
                name={name}
                checked={!draft.other && draft.choices.includes(choice.id)}
                onChange={() => onChange(pick(question, draft, choice.id))}
              />
              <span className="choice-text">
                <span className="choice-label">
                  {choice.label}
                  {isRecommended(question, choice) && (
                    <>
                      {" "}
                      <span className="recommended">Recommended</span>
                    </>
                  )}
                </span>
                {choice.description != null && choice.description !== "" && (
                  <>
                    {" "}
                    <span className="choice-description">
                      {choice.description}
                    </span>
                  </>
                )}
              </span>
            </label>
          ))}
          {hasOther(question) && (
            <label className="question-choice">
              <input
                type="radio"
                name={name}
                checked={draft.other}
                onChange={() => onChange(pick(question, draft, undefined))}
              />
              <span className="choice-text">
                <span className="choice-label">Other</span>
              </span>
            </label>
          )}
        </div>
      )}
      {takesText(question, draft) && (
        <label className="question-text">
          {choices.length === 0 ? "Answer" : "Your own answer"}
          <input
            type="text"
            value={draft.text}
            onChange={(event) =>
              onChange({ ...draft, text: event.target.value })
            }
          />
        </label>
      )}
    </fieldset>
  );
}

function AskCard(props: {
  task: Task;
  params: AskParams;
  primary: boolean;
  connected: boolean;
}) {
  const { task, params, primary, connected } = props;
  const { questions } = params;
  const title = useId();
  useCommands(registry);
  const [drafts, setDrafts] = useState<ReadonlyMap<string, QuestionDraft>>(
    () =>
      new Map(questions.map((question) => [question.id, draftOf(question)])),
  );
  const send = (skip: boolean) => {
    if (!connected) return;
    answerAsk(task.id, params.item, {
      answers: skip ? [] : answersOf(questions, drafts),
    });
  };

  const latest = useRef({ send, connected });
  useEffect(() => {
    latest.current = { send, connected };
  });
  useEffect(() => {
    if (!primary) return undefined;
    const current = () => latest.current;
    return registry.register([
      {
        id: "ask.answer",
        title: "Answer the agent's question",
        group: GROUP,
        shortcut: "Alt+Enter",
        enabled: () => current().connected,
        run: () => current().send(false),
      },
      {
        id: "ask.skip",
        title: "Skip the agent's question",
        group: GROUP,
        shortcut: "Alt+Shift+Enter",
        enabled: () => current().connected,
        run: () => current().send(true),
      },
    ]);
  }, [primary]);

  return (
    <section className="dock-card ask-card" aria-labelledby={title}>
      <header className="dock-head">
        <Icon name="info" />
        <span id={title} className="dock-title">
          {questions.length === 1
            ? "Question from the agent"
            : `${questions.length} questions from the agent`}
        </span>
      </header>
      <form
        className="dock-body"
        onSubmit={(event) => {
          event.preventDefault();
          send(false);
        }}
      >
        {questions.map((question) => (
          <QuestionField
            key={question.id}
            question={question}
            draft={drafts.get(question.id) ?? draftOf(question)}
            onChange={(draft) =>
              setDrafts((held) => new Map(held).set(question.id, draft))
            }
          />
        ))}
        <div className="dock-actions">
          <button
            type="submit"
            disabled={!connected}
            aria-keyshortcuts={
              primary ? registry.ariaKeys("ask.answer") : undefined
            }
          >
            Answer
          </button>
          <button
            type="button"
            className="secondary"
            disabled={!connected}
            aria-keyshortcuts={
              primary ? registry.ariaKeys("ask.skip") : undefined
            }
            onClick={() => send(true)}
          >
            Skip, the agent decides
          </button>
        </div>
        {primary && (
          <Hints
            ids={[
              ["ask.answer", "answer"],
              ["ask.skip", "skip"],
            ]}
          />
        )}
      </form>
    </section>
  );
}

/**
 * The approval dock and the ask form of ADR 0026 under ADR 0086. Each
 * request of the open task that waits on the user shows as a card at the
 * foot of the chat, questions first, then approvals, oldest first. The first
 * card of each kind holds the shortcuts, and answering needs an open
 * connection, since an answer sent while it is down is lost.
 */
export function ApprovalDock({
  task,
  thread,
}: {
  task: Task;
  thread: Thread | undefined;
}) {
  const waiting = useWaiting().filter(
    (entry) => entry.task === task.id && stillPending(thread, entry),
  );
  const connected = useConnectionState().status === "open";
  if (waiting.length === 0) return null;
  const asks = waiting.filter((entry) => entry.kind === "ask");
  const approvals = waiting.filter((entry) => entry.kind === "approval");
  return (
    <div className="approval-dock" role="region" aria-label="Waiting on you">
      {[...asks, ...approvals].map((entry) =>
        entry.kind === "ask" ? (
          <AskCard
            key={entry.item}
            task={task}
            params={entry.params}
            primary={entry === asks[0]}
            connected={connected}
          />
        ) : (
          <ApprovalCard
            key={entry.item}
            task={task}
            params={entry.params}
            primary={entry === approvals[0]}
            connected={connected}
          />
        ),
      )}
    </div>
  );
}
