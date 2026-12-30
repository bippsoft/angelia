// The start of a landing from the review view under ADR 0020, ADR 0076 and
// ADR 0090. `landing/target` names the target and its tip on `origin`, which
// becomes the parent, and `landing/start` sends the tree of the diff on
// screen with the author, the committer and the message the user read.
import type {
  CommitPerson,
  DaemonId,
  LandingStartParams,
  LandingTarget,
  TaskId,
} from "@angelia/protocol";

import type { ProtocolClient } from "./client.ts";
import { branchRef } from "./signing.ts";

/** A name and an email that sign commits, without the moment. */
export interface CommitIdentity {
  name: string;
  email: string;
}

/**
 * Why `identity` cannot stand in a commit header, for the role it plays.
 * The daemon refuses the same names and emails under ADR 0067, and this
 * check only says so before the request goes out.
 */
export function identityProblems(
  identity: CommitIdentity,
  role: "author" | "committer",
): string[] {
  const problems: string[] = [];
  const name = identity.name.trim();
  const email = identity.email.trim();
  if (name === "") problems.push(`The ${role} needs a name.`);
  // Control characters are what this pattern is for.
  // eslint-disable-next-line no-control-regex
  else if (/[<>\u0000-\u001f\u007f]/.test(name))
    problems.push(`The ${role}'s name holds <, > or a control character.`);
  if (!/^[^\s<>@]+@[^\s<>@]+$/.test(email))
    problems.push(
      `The ${role}'s email is not an address such as ada@example.org.`,
    );
  return problems;
}

/** `identity` at the moment `at`, in the time zone of this device. */
export function commitPerson(identity: CommitIdentity, at: Date): CommitPerson {
  return {
    name: identity.name.trim(),
    email: identity.email.trim(),
    seconds: Math.floor(at.getTime() / 1000),
    offset: -at.getTimezoneOffset() * 60,
  };
}

/** Whether `target` is a branch the daemon accepts as a landing's target. */
export function isLandingTarget(target: string): boolean {
  return branchRef(target);
}

/**
 * Reads the target of a landing of `task` and its tip on `origin`. Without
 * `target` the daemon reads the branch `HEAD` names there.
 */
export function readLandingTarget(
  client: Pick<ProtocolClient, "request">,
  task: TaskId,
  daemon: DaemonId,
  target?: string,
): Promise<LandingTarget> {
  return client.request(
    "landing/target",
    { task, ...(target === undefined ? {} : { target }) },
    { daemon },
  );
}

/** What the user read before Land, which `landingParams` sends as it is. */
export interface LandingDraft {
  task: TaskId;
  tree: string;
  target: LandingTarget;
  author: CommitIdentity;
  committer: CommitIdentity;
  message: string;
  /** The moment the author and the committer put on the commit. */
  at: Date;
}

/** The params of `landing/start` for `draft`, with a message that ends in a newline. */
export function landingParams(draft: LandingDraft): LandingStartParams {
  const message = draft.message.trim();
  return {
    task: draft.task,
    tree: draft.tree,
    target: draft.target.target,
    parent: draft.target.parent,
    author: commitPerson(draft.author, draft.at),
    committer: commitPerson(draft.committer, draft.at),
    message: `${message}\n`,
  };
}
