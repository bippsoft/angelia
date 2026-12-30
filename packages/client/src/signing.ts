// The signing screen's own reading of a `signing/request` under ADR 0020,
// ADR 0021, ADR 0072 and ADR 0079. The commit fields come from parsing the
// payload, which is the exact bytes a signer signs, and never from text the
// daemon or the coordinator sends for display. The request's binding and
// routing are compared with the payload, and any difference blocks signing.
import type {
  DaemonId,
  Routing,
  SignatureHeader,
  SigningBinding,
  SigningRequestParams,
  WorkspaceDiff,
  WorkspaceFileChange,
} from "@angelia/protocol";

import type { ProtocolClient } from "./client.ts";

/** An author or a committer as the payload writes them. */
export interface PayloadPerson {
  name: string;
  email: string;
  /** Seconds since the Unix epoch. */
  seconds: number;
  /** The offset of the person's time zone east of UTC, in seconds. */
  offset: number;
}

/** A commit parsed from the bytes of a payload. */
export interface PayloadCommit {
  tree: string;
  parents: readonly string[];
  author: PayloadPerson;
  committer: PayloadPerson;
  /** The headers after `committer`, by name, which ADR 0067 never writes. */
  extraHeaders: readonly string[];
  message: string;
}

export class PayloadError extends Error {
  override readonly name = "PayloadError";
}

const OBJECT_ID = /^[0-9a-f]{40}$|^[0-9a-f]{64}$/;
const PERSON = /^([^<>\n]*) <([^<>\n]*)> (-?\d+) ([+-])(\d{2})(\d{2})$/;

function person(field: string, value: string): PayloadPerson {
  const match = PERSON.exec(value);
  const seconds = Number(match?.[3]);
  if (match === null || !Number.isSafeInteger(seconds))
    throw new PayloadError(`the ${field} line \`${value}\` does not parse`);
  const [, name = "", email = "", , sign, hours = "", minutes = ""] = match;
  const offset = (sign === "-" ? -1 : 1) * (+hours * 3600 + +minutes * 60);
  return { name, email, seconds, offset };
}

/**
 * Parses a commit object without its signature header, as `git commit-tree`
 * and ADR 0067 write it. The headers come in the order `tree`, each
 * `parent`, `author` and `committer`, and a blank line starts the message.
 */
export function parsePayload(payload: string): PayloadCommit {
  const end = payload.indexOf("\n\n");
  if (end < 0)
    throw new PayloadError("the payload has no blank line before its message");
  const lines = payload.slice(0, end).split("\n");
  const take = (field: string): string | undefined => {
    const line = lines[0];
    if (line === undefined || !line.startsWith(`${field} `)) return undefined;
    lines.shift();
    return line.slice(field.length + 1);
  };
  const objectId = (field: string, value: string | undefined): string => {
    if (value === undefined)
      throw new PayloadError(`the payload has no \`${field}\` header`);
    if (!OBJECT_ID.test(value))
      throw new PayloadError(
        `the ${field} \`${value}\` is not a full object id`,
      );
    return value;
  };

  const tree = objectId("tree", take("tree"));
  const parents: string[] = [];
  for (let parent = take("parent"); parent !== undefined;) {
    parents.push(objectId("parent", parent));
    parent = take("parent");
  }
  const author = take("author");
  if (author === undefined)
    throw new PayloadError(
      "the payload has no `author` header after its parents",
    );
  const committer = take("committer");
  if (committer === undefined)
    throw new PayloadError(
      "the payload has no `committer` header after `author`",
    );

  const extraHeaders: string[] = [];
  for (const line of lines) {
    // A line that starts with a space continues the header before it, and
    // git would read one right after `committer` as part of that line.
    if (line.startsWith(" ")) {
      if (extraHeaders.length === 0)
        throw new PayloadError("a line continues the `committer` header");
      continue;
    }
    extraHeaders.push(line.split(" ", 1)[0] ?? line);
  }
  return {
    tree,
    parents,
    author: person("author", author),
    committer: person("committer", committer),
    extraHeaders,
    message: payload.slice(end + 2),
  };
}

/** The routing a `signing/request` arrived under. */
export type SigningRouting = Pick<Routing, "tenant" | "request" | "daemon">;

/** What the screen shows of a request, and why it cannot be signed. */
export interface SigningReview {
  binding: SigningBinding;
  header: SignatureHeader;
  payload: string;
  /** The parsed payload, absent when it does not parse. */
  commit: PayloadCommit | undefined;
  /** The daemon that sent the request, which serves its diff. */
  daemon: DaemonId | undefined;
  /** Why the request cannot be signed. Empty when nothing blocks it. */
  problems: readonly string[];
}

/** The hexadecimal digits of an object id under each signature header. */
const ID_DIGITS: Readonly<Record<SignatureHeader, number>> = {
  gpgsig: 40,
  "gpgsig-sha256": 64,
};

const BIDI_CONTROLS = /[\u202a-\u202e\u2066-\u2069]/;

/** A conservative subset of `git check-ref-format` for a branch. */
export function branchRef(ref: string): boolean {
  const name = ref.slice("refs/heads/".length);
  return (
    ref.startsWith("refs/heads/") &&
    name.length > 0 &&
    // Control characters are what this pattern is for.
    // eslint-disable-next-line no-control-regex
    !/[\u0000-\u0020\u007f~^:?*[\\]|\.\.|@\{|\/\/|\/$|\.$|\.lock$|(^|\/)\./.test(
      name,
    )
  );
}

type RequestCheck = (
  request: SigningRequestParams,
  routing: SigningRouting,
) => string | undefined;

type PayloadCheck = (
  request: SigningRequestParams,
  commit: PayloadCommit,
) => string | undefined;

/** The checks of the binding and the routing, which need no payload. */
const REQUEST_CHECKS: readonly RequestCheck[] = [
  ({ binding }) =>
    /^[0-9a-f]{32}$/.test(binding.nonce)
      ? undefined
      : "The nonce is not 32 lowercase hexadecimal digits.",
  ({ binding }, routing) =>
    routing.request === binding.nonce
      ? undefined
      : "The request's routing does not name the nonce of its binding.",
  ({ binding }, routing) =>
    routing.tenant === binding.tenant
      ? undefined
      : `The binding names tenant ${binding.tenant}, and the request came in tenant ${routing.tenant}.`,
  ({ binding }) =>
    branchRef(binding.target)
      ? undefined
      : `The target ${binding.target} is not a branch under refs/heads/.`,
  ({ binding, header }) =>
    binding.parent.length === ID_DIGITS[header] &&
    OBJECT_ID.test(binding.parent)
      ? undefined
      : `The binding's parent ${binding.parent} is not a full object id for a ${header} repository.`,
];

/**
 * The checks of the payload against the request. The request names the
 * committer that the daemon checks against the signing key, so it must be
 * the committer the payload writes.
 */
const PAYLOAD_CHECKS: readonly PayloadCheck[] = [
  ({ header }, commit) =>
    commit.tree.length === ID_DIGITS[header]
      ? undefined
      : `The payload's tree is not an object id of a ${header} repository.`,
  (_, commit) =>
    commit.parents.length === 1
      ? undefined
      : `The payload has ${commit.parents.length} parents, and a landing commit has one.`,
  ({ binding }, commit) =>
    commit.parents.length !== 1 || commit.parents[0] === binding.parent
      ? undefined
      : `The payload's parent ${commit.parents[0]} differs from the binding's parent ${binding.parent}.`,
  (_, commit) =>
    commit.extraHeaders.length === 0
      ? undefined
      : `The payload carries headers the daemon never writes: ${commit.extraHeaders.join(", ")}.`,
  (_, { author, committer, message }) =>
    [author.name, author.email, committer.name, committer.email, message].some(
      (text) => BIDI_CONTROLS.test(text),
    )
      ? "The payload holds bidirectional control characters, so the text shown can read differently from its bytes."
      : undefined,
  ({ committer: named }, { committer }) =>
    named.name === committer.name &&
    named.email === committer.email &&
    named.seconds === committer.seconds &&
    named.offset === committer.offset
      ? undefined
      : `The request names the committer ${named.name} <${named.email}>, and the payload writes ${committer.name} <${committer.email}>.`,
];

/** Parses the payload of a request and compares it with the binding. */
export function reviewSigningRequest(
  request: SigningRequestParams,
  routing: SigningRouting,
): SigningReview {
  const problems: string[] = [];
  for (const check of REQUEST_CHECKS) {
    const problem = check(request, routing);
    if (problem !== undefined) problems.push(problem);
  }
  let commit: PayloadCommit | undefined;
  try {
    commit = parsePayload(request.payload);
  } catch (error) {
    if (!(error instanceof PayloadError)) throw error;
    problems.push(`The payload does not parse, since ${error.message}.`);
  }
  if (commit !== undefined)
    for (const check of PAYLOAD_CHECKS) {
      const problem = check(request, commit);
      if (problem !== undefined) problems.push(problem);
    }
  return {
    binding: request.binding,
    header: request.header,
    payload: request.payload,
    commit,
    daemon: routing.daemon ?? undefined,
    problems,
  };
}

/** A moment as git shows it, such as `2026-12-29 10:00:00 +0100`. */
export function formatPersonTime({ seconds, offset }: PayloadPerson): string {
  const local = new Date((seconds + offset) * 1000).toISOString();
  const minutes = Math.abs(offset) / 60;
  const zone = `${offset < 0 ? "-" : "+"}${String(Math.floor(minutes / 60)).padStart(2, "0")}${String(minutes % 60).padStart(2, "0")}`;
  return `${local.slice(0, 10)} ${local.slice(11, 19)} ${zone}`;
}

/** One row of the facts the screen shows, and where its value comes from. */
export interface SigningField {
  label: string;
  value: string;
  from: "binding" | "payload";
}

/**
 * The facts of a review in the order the screen shows them. Repository,
 * task and target exist only in the binding, which the daemon compares
 * with the answer, and every other row is parsed from the payload.
 */
export function signingFields({
  binding,
  commit,
}: SigningReview): SigningField[] {
  const fields: SigningField[] = [
    { label: "Repository", value: binding.repository, from: "binding" },
    { label: "Task", value: binding.task, from: "binding" },
    { label: "Target", value: binding.target, from: "binding" },
  ];
  if (commit === undefined) return fields;
  const who = (person: PayloadPerson) =>
    `${person.name} <${person.email}> · ${formatPersonTime(person)}`;
  return [
    ...fields,
    { label: "Parent", value: commit.parents.join(", "), from: "payload" },
    { label: "Tree", value: commit.tree, from: "payload" },
    { label: "Author", value: who(commit.author), from: "payload" },
    { label: "Committer", value: who(commit.committer), from: "payload" },
  ];
}

/** The diff of a landing, read from the daemon and tied to the payload. */
export interface LandingDiff {
  base: string;
  files: number;
  added: number;
  removed: number;
  changes: readonly WorkspaceFileChange[];
  /** Why the diff cannot stand for the commit, which blocks signing. */
  problems: readonly string[];
}

/** The most files one page of `workspace/diff` holds under ADR 0063. */
const PAGE_FILES = 200;

/**
 * Reads every page of the diff of the task's workspace against the tree the
 * payload names. The daemon renders the diff, so each page must name that
 * tree and that task, or signing stays blocked.
 */
export async function readLandingDiff(
  client: Pick<ProtocolClient, "request">,
  review: SigningReview,
): Promise<LandingDiff> {
  const { commit, daemon, binding } = review;
  if (commit === undefined || daemon === undefined)
    throw new Error("the request names no daemon or no tree to diff");
  const changes: WorkspaceFileChange[] = [];
  const problems = new Set<string>();
  let page: WorkspaceDiff | undefined;
  for (let offset: number | undefined = 0; offset !== undefined;) {
    page = await client.request(
      "workspace/diff",
      { task: binding.task, tree: commit.tree, offset, limit: PAGE_FILES },
      { daemon },
    );
    if (page.tree !== commit.tree || page.task !== binding.task)
      problems.add(
        `The daemon's diff compares tree ${page.tree} of task ${page.task}, and the payload lands tree ${commit.tree} of task ${binding.task}.`,
      );
    changes.push(...page.changes);
    const next: number | undefined = page.next ?? undefined;
    offset = next !== undefined && next > offset ? next : undefined;
  }
  if (page === undefined) throw new Error("the diff has no page");
  if (changes.length !== page.files)
    problems.add(
      `The daemon counted ${page.files} changed files and sent ${changes.length}.`,
    );
  return {
    base: page.base,
    files: page.files,
    added: page.added,
    removed: page.removed,
    changes,
    problems: [...problems],
  };
}

/**
 * Whether a key's user IDs hold `email`, by the rule the daemon applies
 * under ADR 0076. The email of a user ID is the text inside its last pair
 * of angle brackets, or the whole user ID without one, and the comparison
 * ignores ASCII case.
 */
export function userIdsHoldEmail(
  userIds: readonly string[],
  email: string,
): boolean {
  const fold = (text: string) =>
    text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
  const wanted = fold(email);
  return userIds.some((id) => {
    const open = id.lastIndexOf("<");
    const close = open < 0 ? -1 : id.indexOf(">", open);
    return fold(close < 0 ? id : id.slice(open + 1, close)) === wanted;
  });
}
