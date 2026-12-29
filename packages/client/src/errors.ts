import type { ErrorObject, UnsupportedVersionData } from "@angelia/protocol";

/** The JSON-RPC error codes of `error_code` in `angelia-protocol`. */
export const errorCode = {
  parseError: -32700,
  invalidRequest: -32600,
  methodNotFound: -32601,
  invalidParams: -32602,
  internalError: -32603,
  /** A peer refused an envelope from a protocol version it does not speak. */
  unsupportedVersion: -32000,
  /** The coordinator cannot reach the daemon a request names. */
  daemonUnavailable: -32001,
  /** The daemon refused to register a repository, such as a jj repository that is not colocated. */
  repositoryRefused: -32002,
  /** No task of the session's tenant has the id a request names. */
  taskNotFound: -32003,
  /** The task's transition table refused the requested state. */
  taskTransitionRefused: -32004,
  /** The daemon refused to create or remove a task workspace. */
  workspaceRefused: -32005,
  /** The `.envrc` of a task workspace waits for the user's approval. */
  envrcUnapproved: -32006,
  /** The daemon could not resolve a task environment or record an approval. */
  environmentRefused: -32007,
  /** The daemon refused to start the agent of a task, such as with a flag that skips permissions. */
  agentRefused: -32008,
  /** The review drafts of a task changed since the revision a save or a submit named. */
  reviewStale: -32009,
  /** No approval rule of the tenant has the id `rule/revoke` named. */
  ruleUnknown: -32010,
  /** The daemon refused a landing whose committer email is a user ID of no key that may sign it. */
  committerRefused: -32011,
  /** The desktop signer did not sign, since `gpg` refused or gave no signature in time. */
  signerFailed: -32013,
} as const;

/**
 * Why a connection ended for good. The client does not reconnect after any
 * of these until the app calls `start()` again.
 */
export type CloseReason =
  /** The app stopped the client. */
  | { kind: "stopped" }
  /** The coordinator closed with 4001 at the session's expiry. */
  | { kind: "session_expired" }
  /** The coordinator closed with 4002 after a logout of this session. */
  | { kind: "logged_out" }
  /** The upgrade was refused with 401, so no valid session exists. */
  | { kind: "unauthenticated"; message: string }
  /** The upgrade was refused for another reason, such as 403 `cross_origin`. */
  | { kind: "refused"; status: number; code: string; message: string }
  /** The transport threw when asked to open, such as for a malformed URL. */
  | { kind: "transport"; message: string }
  /** The coordinator refused an envelope with -32000. */
  | {
      kind: "unsupported_version";
      data: UnsupportedVersionData;
      message: string;
    };

/** A sentence for the user that says why the connection ended. */
export function describeClose(reason: CloseReason): string {
  switch (reason.kind) {
    case "stopped":
      return "Disconnected.";
    case "session_expired":
      return "Your session expired. Log in again.";
    case "logged_out":
      return "This session was logged out. Log in again.";
    case "unauthenticated":
      return "The coordinator needs you to log in.";
    case "refused":
      return `The coordinator refused the connection with ${reason.status} \`${reason.code}\`. ${reason.message}`;
    case "transport":
      return `The connection cannot be opened. ${reason.message}`;
    case "unsupported_version":
      return describeUnsupportedVersion(reason.data);
  }
}

export function describeUnsupportedVersion(
  data: UnsupportedVersionData,
): string {
  const supported = data.supported.join(", ");
  return `The coordinator refused protocol version ${data.found} and speaks version ${supported}. Load a web client that matches this coordinator.`;
}

/** An error response to a request. */
export class RpcError extends Error {
  override readonly name: string = "RpcError";
  readonly code: number;
  readonly data: unknown;
  /** The method of the request it answers. */
  readonly method: string;

  constructor(method: string, error: ErrorObject) {
    super(error.message);
    this.method = method;
    this.code = error.code;
    this.data = error.data;
  }
}

/** The -32000 answer, with the versions the coordinator speaks. */
export class UnsupportedVersionError extends RpcError {
  override readonly name = "UnsupportedVersionError";
  readonly versions: UnsupportedVersionData;

  constructor(
    method: string,
    error: ErrorObject,
    versions: UnsupportedVersionData,
  ) {
    super(method, error);
    this.versions = versions;
  }
}

/**
 * The connection dropped after the request was sent, so whether the peer
 * acted on it is unknown. The client reconnects, and the caller decides
 * whether to send it again.
 */
export class ConnectionLostError extends Error {
  override readonly name = "ConnectionLostError";
  readonly method: string;

  constructor(method: string) {
    super(`the connection dropped before \`${method}\` was answered`);
    this.method = method;
  }
}

/** The connection ended for good, so the request was not answered. */
export class ConnectionClosedError extends Error {
  override readonly name = "ConnectionClosedError";
  readonly reason: CloseReason;

  constructor(reason: CloseReason) {
    super(describeClose(reason));
    this.reason = reason;
  }
}

/** No answer arrived in time. */
export class RequestTimeoutError extends Error {
  override readonly name = "RequestTimeoutError";
  readonly method: string;

  constructor(method: string, timeoutMs: number) {
    super(`\`${method}\` had no answer within ${timeoutMs} ms`);
    this.method = method;
  }
}

/** Whether a value is the `data` of a -32000 error. */
export function isUnsupportedVersionData(
  value: unknown,
): value is UnsupportedVersionData {
  if (typeof value !== "object" || value === null) return false;
  const { found, supported } = value as {
    found?: unknown;
    supported?: unknown;
  };
  return (
    typeof found === "number" &&
    Array.isArray(supported) &&
    supported.every((version) => typeof version === "number")
  );
}
