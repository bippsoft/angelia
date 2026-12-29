import {
  composerBlocked,
  describeError,
  mergeHistory,
  promptsOf,
  searchPrompts,
  threadStatus,
  turnParams,
} from "@angelia/client";
import type { Task } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import {
  type KeyboardEvent,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

import { registry } from "../commands.ts";
import { client, useSession } from "../connection.ts";
import { useLayout } from "../layout.ts";
import { rememberSent, useSentPrompts } from "../prompt-history.ts";
import { useThread } from "../threads.ts";

/** The most matches the history search lists at once. */
const SHOWN_MATCHES = 8;

/** The most rows the message field grows to before it scrolls. */
const MAX_ROWS = 8;

/** Whether a key press carries a modifier other than Shift. */
function modified(event: KeyboardEvent): boolean {
  return event.altKey || event.ctrlKey || event.metaKey;
}

/**
 * The history search of ADR 0087, a field over the composer whose matches
 * the arrow keys walk. Enter puts the chosen prompt in the composer to edit,
 * and Escape closes the search.
 */
function HistorySearch({
  field,
  history,
  onPick,
  onClose,
}: {
  field: RefObject<HTMLInputElement | null>;
  history: readonly string[];
  onPick: (prompt: string) => void;
  /** Closes the search, moving focus back to the composer when `refocus`. */
  onClose: (refocus: boolean) => void;
}) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const list = useId();
  const matches = useMemo(
    () => searchPrompts(history, query).slice(0, SHOWN_MATCHES),
    [history, query],
  );
  const chosen = Math.min(active, matches.length - 1);

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (modified(event)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive(Math.max(0, Math.min(matches.length - 1, chosen + step)));
    } else if (event.key === "Enter") {
      event.preventDefault();
      const prompt = matches[chosen];
      if (prompt !== undefined) onPick(prompt);
    } else if (event.key === "Escape") {
      event.preventDefault();
      onClose(true);
    }
  };

  return (
    <div className="history-search">
      <div className="history-field">
        <Icon name="search" />
        <input
          ref={field}
          role="combobox"
          aria-label="Search earlier prompts"
          aria-expanded={matches.length > 0}
          aria-controls={list}
          aria-activedescendant={
            matches.length > 0 ? `${list}-${chosen}` : undefined
          }
          aria-autocomplete="list"
          placeholder="Search earlier prompts"
          autoFocus
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
          // A match and the search button keep the focus when pressed, so
          // a blur means the user went elsewhere.
          onBlur={() => onClose(false)}
        />
      </div>
      {matches.length === 0 ? (
        <p className="hint">
          {history.length === 0
            ? "No earlier prompts yet."
            : "No earlier prompt matches."}
        </p>
      ) : (
        <ul id={list} role="listbox" aria-label="Earlier prompts">
          {matches.map((prompt, at) => (
            <li
              key={prompt}
              id={`${list}-${at}`}
              role="option"
              aria-selected={at === chosen}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => onPick(prompt)}
            >
              {prompt}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/**
 * The composer of ADR 0026 and ADR 0087 below the chat of `task`. Enter
 * sends the prompt as a `turn/start` and Shift+Enter breaks the line, as the
 * default `send_with` of ADR 0060 sets. The arrow keys recall earlier
 * prompts, `composer.history` searches them, and `composer.interrupt` stops
 * the turn the agent works on.
 */
export function Composer({ task }: { task: Task }) {
  const { thread } = useThread(task.id);
  const { details } = useLayout();
  const user = useSession()?.user_id;
  const sent = useSentPrompts(user);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState<string>();
  const [searching, setSearching] = useState(false);
  // The place of the recalled prompt in the history, and the draft it
  // replaced, while the arrow keys walk the history.
  const [recalled, setRecalled] = useState<{ at: number; draft: string }>();
  const field = useRef<HTMLTextAreaElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const fieldId = useId();

  const blocked = composerBlocked(task);
  const { running } = threadStatus(thread);
  const history = useMemo(
    () => mergeHistory(promptsOf(thread), sent),
    [thread, sent],
  );
  const canSend =
    blocked === undefined &&
    running === undefined &&
    !sending &&
    draft.trim() !== "";

  const { id, daemon } = task;
  const send = async () => {
    if (!canSend) return;
    const text = draft;
    setSending(true);
    setError(undefined);
    try {
      await client.request("turn/start", turnParams(task, text), {
        daemon,
        thread: id,
      });
      if (user !== undefined) rememberSent(user, text);
      setDraft((held) => (held === text ? "" : held));
      setRecalled(undefined);
    } catch (failure) {
      setError(`The prompt was not sent. ${describeError(failure)}`);
    } finally {
      setSending(false);
    }
  };

  const stop = useCallback(async () => {
    if (running === undefined) return;
    setStopping(true);
    setError(undefined);
    try {
      await client.request(
        "turn/interrupt",
        { turn: running },
        { daemon, thread: id },
      );
    } catch (failure) {
      setError(`The turn did not stop. ${describeError(failure)}`);
    } finally {
      setStopping(false);
    }
  }, [running, daemon, id]);

  const open = blocked === undefined;
  useEffect(
    () =>
      registry.register([
        {
          id: "composer.focus",
          title: "Write to the agent",
          group: "Chat",
          shortcut: "Alt+C",
          enabled: () => open,
          run: () => field.current?.focus(),
        },
        {
          id: "composer.history",
          title: "Search earlier prompts",
          group: "Chat",
          shortcut: "Alt+P",
          enabled: () => open,
          run: () => {
            setSearching(true);
            requestAnimationFrame(() => search.current?.focus());
          },
        },
        {
          id: "composer.interrupt",
          title: "Stop the agent's turn",
          group: "Chat",
          shortcut: "Alt+S",
          enabled: () => running !== undefined && !stopping,
          run: () => void stop(),
        },
      ]),
    [open, running, stopping, stop],
  );

  /** Puts `text` in the field with the caret at its end. */
  const fill = (text: string) => {
    setDraft(text);
    requestAnimationFrame(() => {
      const element = field.current;
      if (element === null) return;
      element.focus();
      element.setSelectionRange(text.length, text.length);
    });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing || modified(event)) return;
    const element = event.currentTarget;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
      return;
    }
    if (event.shiftKey) return;
    const before = element.value.slice(0, element.selectionStart);
    const after = element.value.slice(element.selectionEnd);
    // Up walks back from an empty field or a recalled prompt, from its
    // first line, and Down walks forward from its last line to the draft.
    if (
      event.key === "ArrowUp" &&
      !before.includes("\n") &&
      (recalled !== undefined || element.value === "")
    ) {
      const at = (recalled?.at ?? -1) + 1;
      const prompt = history[at];
      if (prompt === undefined) return;
      event.preventDefault();
      setRecalled({ at, draft: recalled?.draft ?? element.value });
      fill(prompt);
    } else if (
      event.key === "ArrowDown" &&
      recalled !== undefined &&
      !after.includes("\n")
    ) {
      event.preventDefault();
      const at = recalled.at - 1;
      if (at < 0) {
        setRecalled(undefined);
        fill(recalled.draft);
      } else {
        setRecalled({ ...recalled, at });
        fill(history[at] ?? "");
      }
    }
  };

  const rows = Math.min(MAX_ROWS, draft.split("\n").length);
  return (
    <form
      className="composer"
      aria-label="Composer"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      {searching && (
        <HistorySearch
          field={search}
          history={history}
          onPick={(prompt) => {
            setSearching(false);
            setRecalled(undefined);
            fill(prompt);
          }}
          onClose={(refocus) => {
            setSearching(false);
            if (refocus) field.current?.focus();
          }}
        />
      )}
      <div className="composer-field">
        <label htmlFor={fieldId}>
          <Icon name="chev" />
          <span className="visually-hidden">Message the agent</span>
        </label>
        <textarea
          id={fieldId}
          ref={field}
          rows={rows}
          placeholder={blocked ?? "Message the agent"}
          aria-keyshortcuts={registry.ariaKeys("composer.focus")}
          disabled={blocked !== undefined}
          value={draft}
          onChange={(event) => {
            setDraft(event.target.value);
            setRecalled(undefined);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className="icon-button"
            aria-label="Search earlier prompts"
            title="Search earlier prompts"
            aria-keyshortcuts={registry.ariaKeys("composer.history")}
            aria-pressed={searching}
            disabled={blocked !== undefined}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => setSearching(!searching)}
          >
            <Icon name="search" />
          </button>
          {details && (
            <span className="hint">
              Enter sends · Shift+Enter breaks the line ·{" "}
              {registry.keys("composer.history")} searches earlier prompts
            </span>
          )}
        </div>
        <div className="composer-actions">
          {/* Issue #143 puts the Build and Plan only switch, the model menu
              and the thinking level here, from `harness/list`. */}
          {running !== undefined && (
            <button
              type="button"
              className="secondary"
              aria-keyshortcuts={registry.ariaKeys("composer.interrupt")}
              disabled={stopping}
              onClick={() => void stop()}
            >
              <Icon name="x" />
              Stop
            </button>
          )}
          <button
            type="submit"
            aria-label="Send"
            title={running === undefined ? "Send" : "The agent is working"}
            disabled={!canSend}
          >
            <Icon name="send" />
          </button>
        </div>
      </div>
      {error !== undefined && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </form>
  );
}
