// The review view of ADR 0088. It lists the files of the task's diff by
// folder, draws each one through `FileDiff` in the unified or split view, and
// keeps the comments as drafts on the daemon under ADR 0075 until the
// reviewer sends them as one turn.
import {
  diffDigest,
  fileName,
  folderOf,
  linesLabel,
  sameComment,
  sideOf,
} from "@angelia/client";
import type {
  ReviewComment,
  ReviewSide,
  Task,
  WorkspaceFileChange,
} from "@angelia/protocol";
import { Icon, useCommands } from "@angelia/ui";
import { Link, useParams } from "@tanstack/react-router";
import {
  type FormEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  type ChangeData,
  type EventMap,
  findChangeByNewLineNumber,
  findChangeByOldLineNumber,
  getChangeKey,
  type HunkData,
} from "react-diff-view";

import { registry } from "../commands.ts";
import { useLayout } from "../layout.ts";
import { parseChange } from "../parse-diff.ts";
import {
  editDrafts,
  isViewed,
  loadReview,
  sendDrafts,
  setReviewLayout,
  setViewed,
  useReview,
  useReviewLayout,
  useViewedMarks,
} from "../reviews.ts";
import { openTask, useTasks } from "../tasks.ts";
import { FileDiff } from "./file-diff.tsx";
import { LandForm } from "./land.tsx";
import { LandingStopped } from "./landing-stopped.tsx";

/** A file with more diff lines than this stays collapsed until opened. */
const LARGE_FILE = 1500;
/** How far beyond the visible part of the view a file's diff mounts. */
const MOUNT_MARGIN = "1200px 0px";

/** The comment form, open on one file at one range of lines. */
interface Draft {
  path: string;
  side: ReviewSide;
  start: number;
  end: number;
  text: string;
  /** The stored comment the form edits, absent for a new one. */
  editing?: ReviewComment;
}

/** The path a comment on `side` of `change` names, under ADR 0075. */
function pathOn(change: WorkspaceFileChange, side: ReviewSide): string {
  return side === "old" ? change.path : (change.new_path ?? change.path);
}

function belongsTo(change: WorkspaceFileChange, comment: ReviewComment) {
  return comment.path === pathOn(change, sideOf(comment));
}

/** The side and line a change of the diff stands for. */
function lineOf(change: ChangeData): { side: ReviewSide; line: number } {
  if (change.type === "delete") return { side: "old", line: change.lineNumber };
  if (change.type === "insert") return { side: "new", line: change.lineNumber };
  return { side: "new", line: change.newLineNumber };
}

function changeAt(hunks: HunkData[], side: ReviewSide, line: number) {
  return side === "old"
    ? findChangeByOldLineNumber(hunks, line)
    : findChangeByNewLineNumber(hunks, line);
}

/** The open or folded state of a file holds for one version of its diff. */
function openKey(change: WorkspaceFileChange): string {
  return `${change.path}\0${diffDigest(change)}`;
}

function lineCount(change: WorkspaceFileChange): number {
  return change.diff === "" ? 0 : change.diff.split("\n").length;
}

export function ReviewPage() {
  const view = useTasks();
  const { taskId } = useParams({ strict: false });

  useEffect(() => {
    openTask(taskId);
    return () => openTask(undefined);
  }, [taskId]);

  const task = taskId === undefined ? undefined : view.tasks.get(taskId);
  if (task === undefined)
    return (
      <section className="review" aria-label="Review">
        {view.listed && (
          <p className="hint">The coordinator has no task {taskId}.</p>
        )}
      </section>
    );
  return <TaskReview key={task.id} task={task} />;
}

function TaskReview({ task }: { task: Task }) {
  const state = useReview(task.id);
  const layout = useReviewLayout();
  const marks = useViewedMarks(task.id);
  const { details } = useLayout();
  const [current, setCurrent] = useState(0);
  const [opened, setOpened] = useState<ReadonlyMap<string, boolean>>(new Map());
  const [draft, setDraft] = useState<Draft | undefined>();
  const [message, setMessage] = useState("");
  const [landing, setLanding] = useState(false);
  const sections = useRef(new Map<string, HTMLElement>());

  // The task is read when the view opens, and its daemon is fixed.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => void loadReview(task), [task.id]);

  const changes = useMemo(() => state.diff?.changes ?? [], [state.diff]);
  const comments = useMemo(() => state.review?.comments ?? [], [state.review]);
  const pending = state.review?.comments.length;
  // Land takes the tree of the diff on screen, so it waits for a diff with
  // changes and for a task in review under ADR 0090.
  const landable =
    task.state === "review" && state.diff !== undefined && state.diff.files > 0;
  const viewedCount = changes.filter((change) =>
    isViewed(marks, change),
  ).length;

  const isOpen = (change: WorkspaceFileChange) =>
    opened.get(openKey(change)) ??
    (!isViewed(marks, change) && lineCount(change) <= LARGE_FILE);

  const focusFile = (at: number) => {
    const change = changes[at];
    if (change === undefined) return;
    setCurrent(at);
    const section = sections.current.get(change.path);
    section?.scrollIntoView({ block: "start" });
    section?.querySelector<HTMLElement>(".review-file-head")?.focus();
  };

  const toggleViewed = (change: WorkspaceFileChange) => {
    const viewed = !isViewed(marks, change);
    setViewed(task.id, change, viewed);
    // Marking a file viewed folds it, and clearing the mark opens it.
    setOpened((held) => new Map(held).set(openKey(change), !viewed));
  };

  const commentOn = (change: WorkspaceFileChange) => {
    const file = parseChange(change);
    const first = file?.hunks
      .flatMap((hunk) => hunk.changes)
      .find((line) => line.type !== "normal");
    const { side, line } =
      first === undefined ? { side: "new" as const, line: 1 } : lineOf(first);
    setOpened((held) => new Map(held).set(openKey(change), true));
    setDraft({
      path: change.path,
      side,
      start: line,
      end: line,
      text: "",
    });
  };

  const send = async (event?: FormEvent) => {
    event?.preventDefault();
    if (await sendDrafts(task, message)) setMessage("");
  };

  // Re-render once a command registers, for the shortcuts shown.
  useCommands(registry);
  // The commands register once and reach the latest state through refs,
  // which each render updates after it commits.
  const latest = useRef({ focusFile, toggleViewed, commentOn, send, layout });
  const at = useRef({ current, changes, landable });
  useEffect(() => {
    latest.current = { focusFile, toggleViewed, commentOn, send, layout };
    at.current = { current, changes, landable };
  });
  useEffect(
    () =>
      registry.register([
        {
          id: "review.next-file",
          title: "Next file",
          group: "Review",
          shortcut: "j",
          run: () =>
            latest.current.focusFile(
              Math.min(at.current.current + 1, at.current.changes.length - 1),
            ),
        },
        {
          id: "review.previous-file",
          title: "Previous file",
          group: "Review",
          shortcut: "k",
          run: () =>
            latest.current.focusFile(Math.max(at.current.current - 1, 0)),
        },
        {
          id: "review.viewed",
          title: "Mark the file viewed or not viewed",
          group: "Review",
          shortcut: "v",
          enabled: () => at.current.changes.length > 0,
          run: () => {
            const change = at.current.changes[at.current.current];
            if (change !== undefined) latest.current.toggleViewed(change);
          },
        },
        {
          id: "review.comment",
          title: "Comment on the file",
          group: "Review",
          shortcut: "c",
          enabled: () => at.current.changes.length > 0,
          run: () => {
            const change = at.current.changes[at.current.current];
            if (change !== undefined) latest.current.commentOn(change);
          },
        },
        {
          id: "review.layout",
          title: "Switch between unified and split view",
          group: "Review",
          shortcut: "s",
          run: () =>
            setReviewLayout(
              latest.current.layout === "split" ? "unified" : "split",
            ),
        },
        {
          id: "review.reload",
          title: "Read the diff and the drafts again",
          group: "Review",
          shortcut: "r",
          run: () => void loadReview(task),
        },
        {
          id: "review.land",
          title: "Land the diff",
          group: "Review",
          shortcut: "l",
          enabled: () => at.current.landable,
          run: () => setLanding(true),
        },
        {
          id: "review.send",
          title: "Send the comments to the agent",
          group: "Review",
          shortcut: "Alt+Shift+S",
          run: () => void latest.current.send(),
        },
      ]),
    [task],
  );

  const folders = useMemo(() => {
    const groups = new Map<string, number[]>();
    changes.forEach((change, index) => {
      const folder = folderOf(change.new_path ?? change.path);
      groups.set(folder, [...(groups.get(folder) ?? []), index]);
    });
    return [...groups];
  }, [changes]);

  return (
    <section className="review" aria-label="Review" data-layout={layout}>
      <div className="review-toolbar">
        <p className="review-totals">
          {state.diff === undefined ? (
            "Reading the diff"
          ) : (
            <>
              <span>
                {state.diff.files} {state.diff.files === 1 ? "file" : "files"}
              </span>
              <span className="card-added">+{state.diff.added}</span>
              <span className="card-removed">−{state.diff.removed}</span>
              <span className="card-note">
                {viewedCount} of {changes.length} viewed
                {details &&
                  ` · against task base ${state.diff.base.slice(0, 7)}`}
              </span>
            </>
          )}
        </p>
        <div className="segmented" role="group" aria-label="Layout">
          {(["unified", "split"] as const).map((choice) => (
            <button
              key={choice}
              type="button"
              aria-pressed={layout === choice}
              aria-keyshortcuts={registry.ariaKeys("review.layout")}
              onClick={() => setReviewLayout(choice)}
            >
              {choice === "unified" ? "Unified" : "Split"}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="review-reload"
          title="Read the diff and the drafts again"
          aria-keyshortcuts={registry.ariaKeys("review.reload")}
          onClick={() => void loadReview(task)}
        >
          <Icon name="reload" />
          Reload
        </button>
        <button
          type="button"
          className="review-land"
          aria-expanded={landing}
          aria-keyshortcuts={registry.ariaKeys("review.land")}
          title={
            landable
              ? "Land the diff on screen"
              : "A task lands from review, with a diff that has changes"
          }
          disabled={!landable && !landing}
          onClick={() => setLanding(!landing)}
        >
          <Icon name="lock" />
          Land
        </button>
        <form className="review-send" onSubmit={(event) => void send(event)}>
          <input
            aria-label="Message to the agent"
            placeholder="Message, optional"
            value={message}
            onChange={(event) => setMessage(event.target.value)}
          />
          <button
            type="submit"
            aria-keyshortcuts={registry.ariaKeys("review.send")}
            disabled={!pending || state.busy !== undefined}
          >
            <Icon name="send" />
            Send{" "}
            <span className="review-badge" data-count={pending ?? 0}>
              {pending ?? 0}
            </span>
          </button>
        </form>
      </div>
      <LandingStopped task={task} />
      {task.state === "landing" && (
        <p role="status" className="review-sent">
          The daemon verified the signature and lands the commit.
        </p>
      )}
      {task.state === "landed" && (
        <p role="status" className="review-sent">
          The task landed.
        </p>
      )}
      {landing && state.diff !== undefined && (
        <LandForm
          key={state.diff.tree}
          task={task}
          diff={state.diff}
          onClose={() => setLanding(false)}
        />
      )}
      {state.loadError !== undefined && (
        <p role="alert" className="error">
          {state.loadError}
        </p>
      )}
      {state.error !== undefined && (
        <p role="alert" className="error">
          {state.error}
        </p>
      )}
      {state.sent !== undefined && (
        <p role="status" className="review-sent">
          Sent {state.sent.count}{" "}
          {state.sent.count === 1 ? "comment" : "comments"} to the agent.{" "}
          <Link to="/tasks/$taskId" params={{ taskId: task.id }}>
            Open the chat
          </Link>
        </p>
      )}
      <div className="review-body">
        <nav className="review-files" aria-label="Changed files">
          {folders.map(([folder, indexes]) => (
            <div key={folder} className="review-folder">
              <p className="review-folder-name">
                {folder === "" ? "Repository root" : folder}
              </p>
              <ul>
                {indexes.map((index) => {
                  const change = changes[index];
                  const count = comments.filter((comment) =>
                    belongsTo(change, comment),
                  ).length;
                  const name = fileName(change.new_path ?? change.path);
                  return (
                    <li
                      key={change.path}
                      aria-current={index === current ? "true" : undefined}
                    >
                      <input
                        type="checkbox"
                        aria-label={`Viewed ${change.path}`}
                        checked={isViewed(marks, change)}
                        onChange={() => toggleViewed(change)}
                      />
                      <button
                        type="button"
                        className="link"
                        onClick={() => focusFile(index)}
                      >
                        {name}
                      </button>
                      {count > 0 && (
                        <span
                          className="review-badge"
                          aria-label={`${count} ${count === 1 ? "comment" : "comments"}`}
                        >
                          {count}
                        </span>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          ))}
          {details && (
            <p className="card-note">
              {registry.keys("review.next-file")} and{" "}
              {registry.keys("review.previous-file")} move ·{" "}
              {registry.keys("review.comment")} comments ·{" "}
              {registry.keys("review.viewed")} marks viewed
            </p>
          )}
        </nav>
        <div className="review-diffs">
          {state.diff !== undefined && changes.length === 0 && (
            <p className="hint">The workspace has no changes.</p>
          )}
          {changes.map((change, index) => (
            <FileSection
              key={change.path}
              task={task}
              change={change}
              layout={layout}
              open={isOpen(change)}
              viewed={isViewed(marks, change)}
              comments={comments.filter((comment) =>
                belongsTo(change, comment),
              )}
              draft={draft?.path === change.path ? draft : undefined}
              setDraft={setDraft}
              saving={state.busy === "saving"}
              onToggle={() =>
                setOpened((held) =>
                  new Map(held).set(openKey(change), !isOpen(change)),
                )
              }
              onFocus={() => setCurrent(index)}
              sectionRef={(element) => {
                if (element === null) sections.current.delete(change.path);
                else sections.current.set(change.path, element);
              }}
            />
          ))}
        </div>
      </div>
    </section>
  );
}

interface FileSectionProps {
  task: Task;
  change: WorkspaceFileChange;
  layout: "unified" | "split";
  open: boolean;
  viewed: boolean;
  comments: ReviewComment[];
  draft: Draft | undefined;
  setDraft: (draft: Draft | undefined) => void;
  saving: boolean;
  onToggle: () => void;
  onFocus: () => void;
  sectionRef: (element: HTMLElement | null) => void;
}

function FileSection(props: FileSectionProps) {
  const { change, open, viewed, onToggle, onFocus, sectionRef } = props;
  const lines = lineCount(change);
  return (
    <section
      ref={sectionRef}
      className="review-file"
      aria-label={change.path}
      data-viewed={viewed ? "" : undefined}
      onFocus={onFocus}
    >
      <button
        type="button"
        className="review-file-head"
        aria-expanded={open}
        onClick={onToggle}
      >
        <Icon name={viewed ? "check" : open ? "down" : "chev"} />
        <code>
          {change.new_path == null
            ? change.path
            : `${change.path} → ${change.new_path}`}
        </code>
        <span className="card-added">+{change.added}</span>
        <span className="card-removed">−{change.removed}</span>
      </button>
      {!open ? (
        lines > LARGE_FILE &&
        !viewed && (
          <p className="card-note review-note">
            {lines.toLocaleString()} diff lines, folded until opened.
          </p>
        )
      ) : change.omitted === true ? (
        <p className="card-note review-note">
          This file is too large for one page of the diff, so its lines are not
          shown.
        </p>
      ) : change.binary === true ? (
        <p className="card-note review-note">Binary file.</p>
      ) : (
        <LazyDiff lines={lines}>
          <CommentedDiff {...props} />
        </LazyDiff>
      )}
    </section>
  );
}

/**
 * Mounts its children once they near the visible part of the view, and
 * keeps them mounted, since `react-diff-view` draws every row it is given.
 */
function LazyDiff({ lines, children }: { lines: number; children: ReactNode }) {
  const holder = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(
    () => typeof IntersectionObserver === "undefined",
  );
  useEffect(() => {
    const element = holder.current;
    if (near || element === null) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setNear(true);
          observer.disconnect();
        }
      },
      { root: element.closest(".view"), rootMargin: MOUNT_MARGIN },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [near]);
  if (near) return children;
  return (
    <div
      ref={holder}
      className="review-placeholder"
      style={{ height: `${lines * 1.5}em` }}
    />
  );
}

function CommentedDiff({
  task,
  change,
  layout,
  comments,
  draft,
  setDraft,
  saving,
}: FileSectionProps) {
  const file = useMemo(() => parseChange(change), [change]);
  const hunks = useMemo(() => file?.hunks ?? [], [file]);

  // Each comment shows below the last line it names, and a comment whose
  // line this diff no longer shows is listed below the file.
  const { widgets, outside } = useMemo(() => {
    const rows = new Map<string, ReactNode[]>();
    const elsewhere: ReviewComment[] = [];
    const add = (key: string, node: ReactNode) =>
      rows.set(key, [...(rows.get(key) ?? []), node]);
    comments.forEach((comment, index) => {
      const line = changeAt(hunks, sideOf(comment), comment.end);
      if (line === undefined) elsewhere.push(comment);
      else
        add(
          getChangeKey(line),
          draft?.editing !== undefined &&
            sameComment(draft.editing, comment) ? null : (
            <CommentCard
              key={index}
              comment={comment}
              saving={saving}
              onEdit={() =>
                setDraft({
                  path: change.path,
                  side: sideOf(comment),
                  start: comment.start,
                  end: comment.end,
                  text: comment.text,
                  editing: comment,
                })
              }
              onDelete={() =>
                void editDrafts(task, { kind: "remove", comment })
              }
            />
          ),
        );
    });
    if (draft !== undefined) {
      const line = changeAt(hunks, draft.side, draft.end);
      const form = (
        <CommentForm
          key="draft"
          task={task}
          change={change}
          draft={draft}
          setDraft={setDraft}
          saving={saving}
        />
      );
      add(line === undefined ? "" : getChangeKey(line), form);
    }
    const widgets: Record<string, ReactNode> = {};
    for (const [key, nodes] of rows)
      if (key !== "")
        widgets[key] = <div className="review-thread">{nodes}</div>;
    return { widgets, outside: [elsewhere, rows.get("")] as const };
  }, [comments, hunks, draft, change, task, saving, setDraft]);

  const selected = useMemo(() => {
    if (draft === undefined) return [];
    const keys: string[] = [];
    for (const hunk of hunks)
      for (const line of hunk.changes) {
        const at = lineOf(line);
        if (
          at.side === draft.side &&
          at.line >= draft.start &&
          at.line <= draft.end
        )
          keys.push(getChangeKey(line));
      }
    return keys;
  }, [draft, hunks]);

  // A gutter click opens the form on that line, and a click with Shift
  // stretches the open form's range on the same side.
  const gutterEvents = useMemo<EventMap>(
    () => ({
      onClick: ({ change: line }, event) => {
        if (line === null) return;
        const { side, line: number } = lineOf(line);
        if (event.shiftKey && draft !== undefined && draft.side === side)
          setDraft({
            ...draft,
            start: Math.min(draft.start, number),
            end: Math.max(draft.end, number),
          });
        else
          setDraft({
            path: change.path,
            side,
            start: number,
            end: number,
            text: draft?.editing === undefined ? (draft?.text ?? "") : "",
          });
      },
    }),
    [draft, change.path, setDraft],
  );

  const [elsewhere, unanchored] = outside;
  return (
    <>
      <FileDiff
        change={change}
        file={file}
        viewType={layout}
        widgets={widgets}
        selectedChanges={selected}
        gutterEvents={gutterEvents}
      />
      {(elsewhere.length > 0 || unanchored !== undefined) && (
        <div className="review-thread review-outside">
          {elsewhere.length > 0 && (
            <p className="card-note">
              These comments name lines this diff does not show.
            </p>
          )}
          {elsewhere.map((comment, index) => (
            <CommentCard
              key={index}
              comment={comment}
              saving={saving}
              onDelete={() =>
                void editDrafts(task, { kind: "remove", comment })
              }
            />
          ))}
          {unanchored}
        </div>
      )}
    </>
  );
}

function CommentCard({
  comment,
  saving,
  onEdit,
  onDelete,
}: {
  comment: ReviewComment;
  saving: boolean;
  onEdit?: () => void;
  onDelete: () => void;
}) {
  const label = linesLabel(comment);
  return (
    <article className="review-comment" aria-label={`Comment on ${label}`}>
      <p className="review-comment-head">
        <Icon name="pencil" />
        <span className="card-note">Draft on {label}</span>
      </p>
      <p className="review-comment-text">{comment.text}</p>
      <p className="review-actions">
        {onEdit !== undefined && (
          <button type="button" disabled={saving} onClick={onEdit}>
            Edit
          </button>
        )}
        <button type="button" disabled={saving} onClick={onDelete}>
          Delete
        </button>
      </p>
    </article>
  );
}

function CommentForm({
  task,
  change,
  draft,
  setDraft,
  saving,
}: {
  task: Task;
  change: WorkspaceFileChange;
  draft: Draft;
  setDraft: (draft: Draft | undefined) => void;
  saving: boolean;
}) {
  const text = useRef<HTMLTextAreaElement>(null);
  useEffect(() => text.current?.focus(), []);
  const valid =
    draft.text.trim() !== "" && draft.start >= 1 && draft.end >= draft.start;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!valid) return;
    const comment: ReviewComment = {
      path: pathOn(change, draft.side),
      side: draft.side,
      start: draft.start,
      end: draft.end,
      text: draft.text,
    };
    const stored = await editDrafts(
      task,
      draft.editing === undefined
        ? { kind: "add", comment }
        : { kind: "replace", from: draft.editing, to: comment },
    );
    if (stored) setDraft(undefined);
  };

  const number = (value: string) => Math.max(0, Math.trunc(Number(value)));
  return (
    <form
      className="review-form"
      aria-label="Comment"
      onSubmit={(event) => void submit(event)}
      onKeyDown={(event) => {
        if (event.key === "Escape") setDraft(undefined);
      }}
    >
      <div className="review-lines">
        <label>
          Side
          <select
            value={draft.side}
            onChange={(event) =>
              setDraft({ ...draft, side: event.target.value as ReviewSide })
            }
          >
            <option value="new">New lines</option>
            <option value="old">Removed lines</option>
          </select>
        </label>
        <label>
          From line
          <input
            type="number"
            min={1}
            value={draft.start}
            onChange={(event) =>
              setDraft({ ...draft, start: number(event.target.value) })
            }
          />
        </label>
        <label>
          To line
          <input
            type="number"
            min={1}
            value={draft.end}
            onChange={(event) =>
              setDraft({ ...draft, end: number(event.target.value) })
            }
          />
        </label>
      </div>
      <label>
        Comment
        <textarea
          ref={text}
          rows={3}
          value={draft.text}
          onChange={(event) => setDraft({ ...draft, text: event.target.value })}
        />
      </label>
      <p className="review-actions">
        <button
          type="button"
          className="secondary"
          onClick={() => setDraft(undefined)}
        >
          Discard
        </button>
        <button type="submit" disabled={!valid || saving}>
          Keep draft
        </button>
      </p>
    </form>
  );
}
