import { AGENTS, describeError } from "@angelia/client";
import { Icon } from "@angelia/ui";
import { useNavigate } from "@tanstack/react-router";
import {
  type FormEvent,
  type KeyboardEvent,
  useEffect,
  useRef,
  useState,
} from "react";

import { useLayout } from "../layout.ts";
import { modelSettings } from "../model-settings.ts";
import { createTask, refreshOffers, useOffers } from "../new-task.ts";

/**
 * The new task form of ADR 0068. It offers the repositories of each daemon
 * that answered the listing, the agents and a prompt. Enter creates the task
 * and Shift+Enter breaks the line, which is `send_with` at its default under
 * ADR 0060.
 */
export function NewTaskPage() {
  const offers = useOffers();
  const { details } = useLayout();
  const navigate = useNavigate();
  const [choice, setChoice] = useState("");
  // `new_task_agent` when it names an agent offered, and otherwise the
  // first agent offered.
  const [agent, setAgent] = useState(() => {
    const stored = modelSettings().agent;
    return stored !== undefined && AGENTS.includes(stored)
      ? stored
      : (AGENTS[0] ?? "");
  });
  const [prompt, setPrompt] = useState("");
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string>();
  const first = useRef<HTMLSelectElement>(null);

  useEffect(() => {
    void refreshOffers();
    first.current?.focus();
  }, []);

  const connected = offers.daemons.flatMap((offer) =>
    offer.status === "connected" ? [offer] : [],
  );
  const choices = connected.flatMap((offer) =>
    offer.repositories.map((repository) => ({
      value: `${offer.daemon}\n${repository.id}`,
      daemon: offer.daemon,
      repository: repository.id,
    })),
  );
  // Keep the choice while it is offered, and otherwise take the first one.
  const selected =
    choices.find((candidate) => candidate.value === choice) ?? choices[0];
  const missing = offers.daemons.filter(
    (offer) => offer.status !== "connected",
  );

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (selected === undefined || prompt.trim() === "" || creating) return;
    setCreating(true);
    setError(undefined);
    try {
      const taskId = await createTask({
        daemon: selected.daemon,
        repository: selected.repository,
        agent,
        prompt,
      });
      await navigate({ to: "/tasks/$taskId", params: { taskId } });
    } catch (failure) {
      setError(describeError(failure));
      setCreating(false);
    }
  };

  const onPromptKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      void submit();
    }
  };

  return (
    <section className="settings new-task" aria-labelledby="new-task-title">
      <div className="toolbar">
        <h2 id="new-task-title">
          <Icon name="plus" />
          New task
        </h2>
        <button
          type="button"
          className="icon-button"
          disabled={offers.listing}
          onClick={() => void refreshOffers()}
        >
          <Icon name="reload" />
          {offers.listing ? "Listing" : "List again"}
        </button>
      </div>
      <form className="settings-body" onSubmit={(event) => void submit(event)}>
        <div className="panel field">
          <label htmlFor="new-task-repository">Repository</label>
          <select
            id="new-task-repository"
            ref={first}
            value={selected?.value ?? ""}
            onChange={(event) => setChoice(event.target.value)}
          >
            {choices.length === 0 && (
              <option value="">
                {offers.listing ? "Listing repositories" : "None offered"}
              </option>
            )}
            {connected.map((offer) => (
              <optgroup key={offer.daemon} label={offer.name}>
                {offer.repositories.map((repository) => (
                  <option
                    key={repository.id}
                    value={`${offer.daemon}\n${repository.id}`}
                  >
                    {repository.path}
                  </option>
                ))}
              </optgroup>
            ))}
          </select>
          {!offers.listing && choices.length === 0 && (
            <span className="hint">
              Only repositories on connected daemons are offered. Register a
              repository on a daemon that is connected, then list again.
            </span>
          )}
          {missing.length > 0 && (
            <ul className="offline" aria-label="Daemons not offered">
              {missing.map((offer) => (
                <li key={offer.daemon}>
                  <Icon name="x" /> {offer.name}{" "}
                  {offer.status === "unreachable"
                    ? "is not connected"
                    : `did not list its repositories. ${offer.message}`}
                </li>
              ))}
            </ul>
          )}
          {offers.error !== undefined && (
            <span role="alert" className="error">
              The daemons were not listed. {offers.error}
            </span>
          )}
        </div>
        <div className="panel field">
          <label htmlFor="new-task-agent">Agent</label>
          <select
            id="new-task-agent"
            value={agent}
            onChange={(event) => setAgent(event.target.value)}
          >
            {AGENTS.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </select>
          {details && (
            <span className="hint">
              Every daemon is offered both harnesses. The first turn takes its
              model, thinking level and mode from Settings, Models and agents.
            </span>
          )}
        </div>
        <div className="panel field">
          <label htmlFor="new-task-prompt">Prompt</label>
          <textarea
            id="new-task-prompt"
            value={prompt}
            rows={6}
            required
            aria-describedby="new-task-keys"
            onChange={(event) => setPrompt(event.target.value)}
            onKeyDown={onPromptKey}
          />
          <span id="new-task-keys" className="hint">
            Enter creates the task, Shift+Enter starts a new line
          </span>
        </div>
        {error !== undefined && (
          <p role="alert" className="error">
            The task was not created. {error}
          </p>
        )}
        <div className="actions">
          <button
            type="submit"
            disabled={
              selected === undefined || prompt.trim() === "" || creating
            }
          >
            <Icon name="send" />
            {creating ? "Creating" : "Create task"}
          </button>
        </div>
      </form>
    </section>
  );
}
