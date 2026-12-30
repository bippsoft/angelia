// The Land form of the review view under ADR 0020 and ADR 0090. It shows the
// tree of the diff on screen, the target and its tip on `origin` from
// `landing/target`, the author, the committer, the moment and the message,
// and sends exactly those with `landing/start`. The daemon then sends the
// signing request to the desktop app, which signs it under ADR 0082.
import {
  type CommitIdentity,
  commitPerson,
  describeError,
  errorCode,
  formatPersonTime,
  identityProblems,
  isLandingTarget,
  landingParams,
  readLandingTarget,
  type ReviewDiff,
  RpcError,
} from "@angelia/client";
import type { LandingTarget, SigningBinding, Task } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import { Link } from "@tanstack/react-router";
import { type FormEvent, useEffect, useRef, useState } from "react";

import { client } from "../connection.ts";
import { setCommitter, useCommitter } from "../landing.ts";
import { platform } from "../platform.ts";

const NOBODY: CommitIdentity = { name: "", email: "" };

type TargetView =
  | { status: "reading" }
  | { status: "read"; read: LandingTarget }
  | { status: "failed"; error: string };

function IdentityFields({
  role,
  identity,
  onChange,
}: {
  role: "Author" | "Committer";
  identity: CommitIdentity;
  onChange: (identity: CommitIdentity) => void;
}) {
  return (
    <div className="land-identity">
      <label>
        {role} name
        <input
          value={identity.name}
          autoComplete="name"
          onChange={(event) =>
            onChange({ ...identity, name: event.target.value })
          }
        />
      </label>
      <label>
        {role} email
        <input
          type="email"
          value={identity.email}
          autoComplete="email"
          onChange={(event) =>
            onChange({ ...identity, email: event.target.value })
          }
        />
      </label>
    </div>
  );
}

export function LandForm({
  task,
  diff,
  onClose,
}: {
  task: Task;
  diff: ReviewDiff;
  onClose: () => void;
}) {
  const stored = useCommitter();
  const [branch, setBranch] = useState("");
  const [target, setTarget] = useState<TargetView>({ status: "reading" });
  const [committer, setCommitterFields] = useState(stored ?? NOBODY);
  const [authorIsCommitter, setAuthorIsCommitter] = useState(true);
  const [author, setAuthor] = useState(stored ?? NOBODY);
  const [message, setMessage] = useState("");
  // The moment the commit carries is read when the form opens, so the
  // form shows the time it sends.
  const [at] = useState(() => new Date());
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string>();
  const [started, setStarted] = useState<SigningBinding>();
  const reads = useRef(0);

  // The form opens in `reading`, so only a later read sets it again.
  const fetchTarget = (named?: string) => {
    const read = ++reads.current;
    readLandingTarget(client, task.id, task.daemon, named).then(
      (answer) => {
        if (read !== reads.current) return;
        setTarget({ status: "read", read: answer });
        setBranch(answer.target);
      },
      (failure: unknown) => {
        if (read !== reads.current) return;
        setTarget({ status: "failed", error: describeError(failure) });
      },
    );
  };
  const readTarget = (named: string) => {
    setTarget({ status: "reading" });
    fetchTarget(named);
  };
  // The target is read once when the form opens, and again on request.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => fetchTarget(), [task.id]);

  const shownAuthor = authorIsCommitter ? committer : author;
  const read = target.status === "read" ? target.read : undefined;
  const current = read !== undefined && read.target === branch;
  const problems = [
    ...(isLandingTarget(branch) || target.status === "reading"
      ? []
      : ["The target is not a branch under refs/heads/."]),
    ...(read !== undefined && !current
      ? [`Read the tip of ${branch} before landing on it.`]
      : []),
    ...identityProblems(committer, "committer"),
    ...(authorIsCommitter ? [] : identityProblems(author, "author")),
    ...(message.trim() === "" ? ["The message is empty."] : []),
  ];
  const ready =
    current && problems.length === 0 && task.state === "review" && !sending;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!ready || read === undefined) return;
    setSending(true);
    setError(undefined);
    setStarted(undefined);
    try {
      const params = landingParams({
        task: task.id,
        tree: diff.tree,
        target: read,
        author: shownAuthor,
        committer,
        message,
        at,
      });
      const binding = await client.request("landing/start", params, {
        daemon: task.daemon,
      });
      setCommitter(committer);
      setStarted(binding);
    } catch (failure) {
      setError(
        failure instanceof RpcError &&
          failure.code === errorCode.committerRefused
          ? `The daemon refused the committer, since ${failure.message}. Enter an email that is a user ID of the key you sign with.`
          : `The landing did not start. ${describeError(failure)}`,
      );
    } finally {
      setSending(false);
    }
  };

  const moment = formatPersonTime(commitPerson(committer, at));
  return (
    <form
      className="panel land"
      aria-label="Land"
      onSubmit={(event) => void submit(event)}
      onKeyDown={(event) => {
        if (event.key === "Escape") onClose();
      }}
    >
      <h3>
        <Icon name="lock" /> Land this diff
      </h3>
      <p className="hint">
        The daemon builds one commit from these fields onto the tip of the
        target, and the desktop app signs it.
      </p>
      <div className="land-target">
        <label>
          Target
          <input
            value={branch}
            spellCheck={false}
            onChange={(event) => setBranch(event.target.value)}
          />
        </label>
        <button
          type="button"
          disabled={!isLandingTarget(branch) || target.status === "reading"}
          onClick={() => readTarget(branch)}
        >
          <Icon name="reload" />
          Read the tip
        </button>
      </div>
      <dl className="land-facts">
        <dt>Tree</dt>
        <dd>
          <code>{diff.tree}</code>
        </dd>
        <dt>Parent</dt>
        <dd>
          {target.status === "reading" ? (
            "Reading the tip of the target on origin"
          ) : target.status === "failed" ? (
            <span className="error">{target.error}</span>
          ) : (
            <code>{target.read.parent}</code>
          )}
        </dd>
        <dt>Date</dt>
        <dd>{moment}, when this form opened</dd>
      </dl>
      <fieldset>
        <legend>Committer</legend>
        <IdentityFields
          role="Committer"
          identity={committer}
          onChange={setCommitterFields}
        />
        <p className="hint" id="land-committer-note">
          The email must be a user ID of the OpenPGP key you sign with. The
          daemon refuses any other email before it asks for a signature, and
          GitHub marks the commit verified only when this email is also verified
          on the account that holds the key. This device keeps the name and
          email for the next landing.
        </p>
      </fieldset>
      <fieldset>
        <legend>Author</legend>
        <label className="check">
          <input
            type="checkbox"
            checked={authorIsCommitter}
            onChange={(event) => {
              setAuthorIsCommitter(event.target.checked);
              if (!event.target.checked) setAuthor(committer);
            }}
          />
          The author is the committer
        </label>
        {authorIsCommitter ? (
          <p className="hint">
            {shownAuthor.name || "No name"} &lt;
            {shownAuthor.email || "no email"}&gt;
          </p>
        ) : (
          <IdentityFields
            role="Author"
            identity={author}
            onChange={setAuthor}
          />
        )}
      </fieldset>
      <label>
        Message
        <textarea
          rows={4}
          value={message}
          onChange={(event) => setMessage(event.target.value)}
        />
      </label>
      {problems.length > 0 && target.status !== "reading" && (
        <ul className="problems" aria-label="Before landing">
          {problems.map((problem) => (
            <li key={problem}>{problem}</li>
          ))}
        </ul>
      )}
      {error !== undefined && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      {started !== undefined && (
        <p role="status" className="land-started">
          The daemon sent the signing request {started.nonce.slice(0, 8)} for{" "}
          <code>{started.target}</code>.{" "}
          {platform.signing ? (
            <Link to="/signing/$nonce" params={{ nonce: started.nonce }}>
              Review and sign
            </Link>
          ) : (
            "Sign it in the Angelia desktop app, since the web client cannot sign."
          )}{" "}
          It expires after 15 minutes, and landing again replaces it.
        </p>
      )}
      <p className="review-actions">
        <button type="button" className="secondary" onClick={onClose}>
          Close
        </button>
        <button type="submit" disabled={!ready}>
          {sending ? "Starting the landing" : "Start the landing"}
        </button>
      </p>
    </form>
  );
}
