// The WebSocket protocol client of ADR 0046. It speaks JSON-RPC 2.0 inside
// the v1 envelope of ADR 0008, on the generated types of ADR 0037.
import type {
  DaemonId,
  Direction,
  ErrorObject,
  Id,
  NotificationMethod,
  NotificationMethods,
  RequestMethod,
  RequestMethods,
  Routing,
  TenantId,
  ThreadId,
} from "@angelia/protocol";

import { type Backoff, DEFAULT_BACKOFF, backoffDelay } from "./backoff.ts";
import {
  type CloseReason,
  ConnectionClosedError,
  ConnectionLostError,
  RequestTimeoutError,
  RpcError,
  UnsupportedVersionError,
  describeUnsupportedVersion,
  errorCode,
  isUnsupportedVersionData,
} from "./errors.ts";
import { PROTOCOL_VERSION } from "./http.ts";

/** The close code the coordinator sends when the session expires. */
export const CLOSE_SESSION_EXPIRED = 4001;

/** The close code the coordinator sends when the session is logged out. */
export const CLOSE_LOGGED_OUT = 4002;

type ClientSent = Exclude<
  Direction,
  "daemon_to_client" | "coordinator_to_client"
>;

/** A request method the client sends, to a daemon or to the coordinator. */
export type ClientRequestMethod = {
  [M in RequestMethod]: RequestMethods[M]["direction"] extends ClientSent
    ? M
    : never;
}[RequestMethod];

/** A request method the daemon sends, which the client answers. */
export type IncomingRequestMethod = {
  [
    M in RequestMethod
  ]: RequestMethods[M]["direction"] extends "daemon_to_client" ? M : never;
}[RequestMethod];

/** A notification method the daemon or the coordinator sends. */
export type IncomingNotificationMethod = {
  [N in NotificationMethod]: NotificationMethods[N]["direction"] extends
    "daemon_to_client" | "coordinator_to_client"
    ? N
    : never;
}[NotificationMethod];

export type Params<M extends RequestMethod> = RequestMethods[M]["params"];
export type Result<M extends RequestMethod> = RequestMethods[M]["result"];

/** The callbacks a transport reports to. */
export interface SocketEvents {
  open(): void;
  /** A message, which v1 allows only as text. */
  message(data: unknown): void;
  close(code: number, reason: string): void;
}

/** An open or opening transport. */
export interface SocketHandle {
  send(text: string): void;
  close(code?: number, reason?: string): void;
}

/**
 * Opens a transport to `url`. The browser's `WebSocket` is the default, and
 * the desktop app can supply its own.
 */
export type Connect = (url: string, events: SocketEvents) => SocketHandle;

export const browserConnect: Connect = (url, events) => {
  const socket = new WebSocket(url);
  socket.onopen = () => events.open();
  socket.onmessage = (event) => events.message(event.data);
  socket.onclose = (event) => events.close(event.code, event.reason);
  return {
    send: (text) => socket.send(text),
    close: (code, reason) => socket.close(code, reason),
  };
};

/** Where the client is. */
export type ConnectionState =
  /** Not started. */
  | { status: "idle" }
  /** Opening a socket. `attempt` is 0 for the first try after `start()`. */
  | { status: "connecting"; attempt: number }
  | { status: "open" }
  /** Lost the connection, and retrying at `retryAt` in epoch milliseconds. */
  | { status: "waiting"; attempt: number; retryAt: number }
  /** Ended for good. */
  | { status: "closed"; reason: CloseReason };

/** A failure the client cannot tie to one of its own requests. */
export interface ProtocolProblem {
  message: string;
  error?: ErrorObject;
}

export interface ClientOptions {
  /** The WebSocket URL, such as `wss://c.example:8470/api/v1/ws`. */
  url: string;
  connect?: Connect;
  /**
   * Asked when a socket closes before it opened, since a browser hides the
   * HTTP answer to a refused upgrade. A reason ends the connection, and
   * `undefined` means retry.
   */
  diagnose?: () => Promise<CloseReason | undefined>;
  backoff?: Partial<Backoff>;
  /** How long a request waits for its answer, queued time included. */
  requestTimeoutMs?: number;
  /** Returns a number in [0, 1) for the backoff jitter. */
  random?: () => number;
}

/** Where a request goes, beside its method and params. */
export interface Target {
  daemon?: DaemonId;
  thread?: ThreadId;
}

export interface RequestOptions extends Target {
  timeoutMs?: number;
}

/**
 * A request the client keeps alive across reconnects. It is sent when it is
 * registered and again each time the connection opens, so the peer holds
 * the same subscriptions after a coordinator restart.
 */
export interface Subscription<M extends ClientRequestMethod> extends Target {
  method: M;
  params: Params<M>;
  onResult?: (result: Result<M>) => void;
  onError?: (error: Error) => void;
}

interface Pending {
  method: string;
  target: Target;
  params: unknown;
  sent: boolean;
  resolve(result: unknown): void;
  reject(error: Error): void;
  timer: ReturnType<typeof setTimeout> | undefined;
}

type RequestHandler = (params: unknown, routing: Routing) => unknown;

export class ProtocolClient {
  readonly #url: string;
  readonly #connect: Connect;
  readonly #diagnose: (() => Promise<CloseReason | undefined>) | undefined;
  readonly #backoff: Backoff;
  readonly #timeoutMs: number;
  readonly #random: () => number;

  #tenant: TenantId | undefined;
  #state: ConnectionState = { status: "idle" };
  #socket: SocketHandle | undefined;
  /** Bumped for each socket, so callbacks of an old one are ignored. */
  #generation = 0;
  #retryTimer: ReturnType<typeof setTimeout> | undefined;
  #nextId = 1;
  readonly #pending = new Map<number, Pending>();
  readonly #subscriptions = new Map<
    number,
    Subscription<ClientRequestMethod>
  >();
  #nextSubscription = 1;
  readonly #notificationHandlers = new Map<
    string,
    Set<(params: unknown, routing: Routing) => void>
  >();
  readonly #requestHandlers = new Map<string, RequestHandler>();
  readonly #requestObservers = new Map<
    string,
    Set<(params: unknown, routing: Routing) => void>
  >();
  readonly #stateListeners = new Set<(state: ConnectionState) => void>();
  readonly #problemListeners = new Set<(problem: ProtocolProblem) => void>();

  constructor(options: ClientOptions) {
    this.#url = options.url;
    this.#connect = options.connect ?? browserConnect;
    this.#diagnose = options.diagnose;
    this.#backoff = { ...DEFAULT_BACKOFF, ...options.backoff };
    this.#timeoutMs = options.requestTimeoutMs ?? 30_000;
    this.#random = options.random ?? Math.random;
  }

  get state(): ConnectionState {
    return this.#state;
  }

  /**
   * Connects for `tenant`, which every envelope names. A started client
   * stays as it is, and a closed one connects afresh.
   */
  start(tenant: TenantId): void {
    this.#tenant = tenant;
    if (this.#state.status !== "idle" && this.#state.status !== "closed")
      return;
    this.#open(0);
  }

  /** Closes the connection for good and fails every outstanding request. */
  stop(): void {
    this.#end({ kind: "stopped" });
  }

  /** Skips the rest of a backoff wait. */
  retryNow(): void {
    if (this.#state.status !== "waiting") return;
    this.#open(this.#state.attempt);
  }

  /** Resolves once the connection is open, and rejects once it closes for good. */
  opened(): Promise<void> {
    return new Promise((resolve, reject) => {
      const check = (state: ConnectionState): boolean => {
        if (state.status === "open") resolve();
        else if (state.status === "closed")
          reject(new ConnectionClosedError(state.reason));
        else return false;
        return true;
      };
      if (check(this.#state)) return;
      const unsubscribe = this.onState((state) => {
        if (check(state)) unsubscribe();
      });
    });
  }

  /**
   * Sends a request and resolves with its result. A request made while the
   * connection is down waits for it. A request already sent when the
   * connection drops fails with `ConnectionLostError`.
   */
  request<M extends ClientRequestMethod>(
    method: M,
    params: Params<M>,
    options: RequestOptions = {},
  ): Promise<Result<M>> {
    return this.#request(method, params, options, true) as Promise<Result<M>>;
  }

  /**
   * Registers a request to replay after every reconnect, and returns the
   * function that removes it. Removing it stops the replay and does not tell
   * the peer.
   */
  subscribe<M extends ClientRequestMethod>(
    subscription: Subscription<M>,
  ): () => void {
    const key = this.#nextSubscription++;
    const entry = subscription as unknown as Subscription<ClientRequestMethod>;
    this.#subscriptions.set(key, entry);
    if (this.#state.status === "open") this.#replay(entry);
    return () => {
      this.#subscriptions.delete(key);
    };
  }

  /** The registered subscriptions, in the order they replay. */
  subscriptions(): readonly Subscription<ClientRequestMethod>[] {
    return [...this.#subscriptions.values()];
  }

  /** Calls `handler` for each notification of `method`, until the returned function runs. */
  on<N extends IncomingNotificationMethod>(
    method: N,
    handler: (
      params: NotificationMethods[N]["params"],
      routing: Routing,
    ) => void,
  ): () => void {
    let handlers = this.#notificationHandlers.get(method);
    if (handlers === undefined) {
      handlers = new Set();
      this.#notificationHandlers.set(method, handlers);
    }
    const stored = handler as (params: unknown, routing: Routing) => void;
    handlers.add(stored);
    return () => {
      handlers.delete(stored);
    };
  }

  /**
   * Answers requests of `method` from a daemon with what `handler` returns.
   * A method without a handler is answered with method not found.
   */
  handle<M extends IncomingRequestMethod>(
    method: M,
    handler: (
      params: Params<M>,
      routing: Routing,
    ) => Result<M> | Promise<Result<M>>,
  ): () => void {
    this.#requestHandlers.set(method, handler as RequestHandler);
    return () => {
      if (this.#requestHandlers.get(method) === (handler as RequestHandler)) {
        this.#requestHandlers.delete(method);
      }
    };
  }

  /**
   * Calls `listener` with each request of `method` from a daemon, beside the
   * handler that answers it, so the desktop app can raise a notification.
   */
  observe<M extends IncomingRequestMethod>(
    method: M,
    listener: (params: Params<M>, routing: Routing) => void,
  ): () => void {
    let listeners = this.#requestObservers.get(method);
    if (listeners === undefined) {
      listeners = new Set();
      this.#requestObservers.set(method, listeners);
    }
    const stored = listener as (params: unknown, routing: Routing) => void;
    listeners.add(stored);
    return () => {
      listeners.delete(stored);
    };
  }

  onState(listener: (state: ConnectionState) => void): () => void {
    this.#stateListeners.add(listener);
    return () => {
      this.#stateListeners.delete(listener);
    };
  }

  /** Reports error answers and malformed messages that match no request. */
  onProblem(listener: (problem: ProtocolProblem) => void): () => void {
    this.#problemListeners.add(listener);
    return () => {
      this.#problemListeners.delete(listener);
    };
  }

  #setState(state: ConnectionState): void {
    this.#state = state;
    for (const listener of [...this.#stateListeners]) listener(state);
  }

  #problem(problem: ProtocolProblem): void {
    for (const listener of [...this.#problemListeners]) listener(problem);
  }

  #open(attempt: number): void {
    clearTimeout(this.#retryTimer);
    this.#retryTimer = undefined;
    const generation = ++this.#generation;
    let opened = false;
    this.#setState({ status: "connecting", attempt });
    const current = () => generation === this.#generation;
    const events: SocketEvents = {
      open: () => {
        if (!current()) return;
        opened = true;
        this.#setState({ status: "open" });
        for (const subscription of this.#subscriptions.values())
          this.#replay(subscription);
        for (const [id, pending] of this.#pending) {
          if (!pending.sent) this.#transmit(id, pending);
        }
      },
      message: (data) => {
        if (current()) this.#receive(data);
      },
      close: (code) => {
        if (!current()) return;
        this.#socket = undefined;
        this.#dropped();
        if (code === CLOSE_SESSION_EXPIRED)
          return this.#end({ kind: "session_expired" });
        if (code === CLOSE_LOGGED_OUT) return this.#end({ kind: "logged_out" });
        if (opened || this.#diagnose === undefined)
          return this.#wait(opened ? 1 : attempt + 1);
        this.#diagnose().then(
          (reason) => {
            if (!current()) return;
            if (reason === undefined) this.#wait(attempt + 1);
            else this.#end(reason);
          },
          () => {
            if (current()) this.#wait(attempt + 1);
          },
        );
      },
    };
    try {
      this.#socket = this.#connect(this.#url, events);
    } catch (failure) {
      // Such as a malformed URL, which no retry fixes.
      const message =
        failure instanceof Error ? failure.message : String(failure);
      this.#end({ kind: "transport", message });
    }
  }

  #wait(attempt: number): void {
    const delay = backoffDelay(this.#backoff, attempt, this.#random);
    this.#setState({ status: "waiting", attempt, retryAt: Date.now() + delay });
    this.#retryTimer = setTimeout(() => {
      this.#retryTimer = undefined;
      this.#open(attempt);
    }, delay);
  }

  /** Fails the requests the dropped socket carried. Queued ones keep waiting. */
  #dropped(): void {
    for (const [id, pending] of this.#pending) {
      if (!pending.sent) continue;
      this.#settle(id);
      pending.reject(new ConnectionLostError(pending.method));
    }
  }

  #end(reason: CloseReason): void {
    this.#generation++;
    clearTimeout(this.#retryTimer);
    this.#retryTimer = undefined;
    const socket = this.#socket;
    this.#socket = undefined;
    socket?.close(1000, reason.kind);
    const error = new ConnectionClosedError(reason);
    for (const [id, pending] of this.#pending) {
      this.#settle(id);
      pending.reject(error);
    }
    this.#setState({ status: "closed", reason });
  }

  #request(
    method: string,
    params: unknown,
    options: RequestOptions,
    queue: boolean,
  ): Promise<unknown> {
    if (this.#state.status === "closed") {
      return Promise.reject(new ConnectionClosedError(this.#state.reason));
    }
    if (!queue && this.#state.status !== "open") {
      return Promise.reject(new ConnectionLostError(method));
    }
    const id = this.#nextId++;
    const timeoutMs = options.timeoutMs ?? this.#timeoutMs;
    return new Promise((resolve, reject) => {
      const pending: Pending = {
        method,
        target: { daemon: options.daemon, thread: options.thread },
        params,
        sent: false,
        resolve,
        reject,
        timer: setTimeout(() => {
          this.#settle(id);
          reject(new RequestTimeoutError(method, timeoutMs));
        }, timeoutMs),
      };
      this.#pending.set(id, pending);
      if (this.#state.status === "open") this.#transmit(id, pending);
    });
  }

  #replay(subscription: Subscription<ClientRequestMethod>): void {
    const { method, params, daemon, thread, onResult, onError } = subscription;
    this.#request(method, params, { daemon, thread }, false).then(
      (result) =>
        (onResult as ((result: unknown) => void) | undefined)?.(result),
      (error: Error) => {
        // A drop replays the subscription on the next open.
        if (!(error instanceof ConnectionLostError)) onError?.(error);
      },
    );
  }

  #settle(id: number): Pending | undefined {
    const pending = this.#pending.get(id);
    if (pending === undefined) return undefined;
    clearTimeout(pending.timer);
    this.#pending.delete(id);
    return pending;
  }

  #transmit(id: number, pending: Pending): void {
    pending.sent = true;
    const frame: Record<string, unknown> = {
      jsonrpc: "2.0",
      id,
      method: pending.method,
    };
    if (pending.params !== undefined) frame.params = pending.params;
    const routing = this.#routing(pending.method, pending.target);
    // The coordinator answers for a daemon it cannot reach with this id.
    if (routing.daemon !== undefined) routing.request = id;
    this.#send(routing, frame);
  }

  #routing(kind: string, target: Target): Routing {
    const routing: Routing = { tenant: this.#tenant ?? "", kind };
    if (target.daemon !== undefined) routing.daemon = target.daemon;
    if (target.thread !== undefined) routing.thread = target.thread;
    return routing;
  }

  #send(routing: Routing, payload: unknown): void {
    this.#socket?.send(
      JSON.stringify({ version: PROTOCOL_VERSION, routing, payload }),
    );
  }

  #receive(data: unknown): void {
    if (typeof data !== "string") {
      return this.#problem({
        message:
          "the coordinator sent a binary message, which protocol v1 does not use",
      });
    }
    let envelope: unknown;
    try {
      envelope = JSON.parse(data);
    } catch {
      return this.#problem({
        message: "the coordinator sent a message that is not JSON",
      });
    }
    if (
      !isRecord(envelope) ||
      !isRecord(envelope.routing) ||
      !isRecord(envelope.payload)
    ) {
      return this.#problem({
        message: "the coordinator sent a message that is not an envelope",
      });
    }
    const routing = envelope.routing as unknown as Routing;
    const frame = envelope.payload;
    if (envelope.version !== PROTOCOL_VERSION) {
      return this.#problem({
        message: `the coordinator sent an envelope of protocol version ${String(envelope.version)}, and this client speaks version ${PROTOCOL_VERSION}`,
      });
    }
    if ("result" in frame || "error" in frame) return this.#response(frame);
    if (typeof frame.method !== "string") {
      return this.#problem({
        message: "the coordinator sent a frame without a method",
      });
    }
    if ("id" in frame)
      return this.#incomingRequest(
        frame.id as Id,
        frame.method,
        frame.params,
        routing,
      );
    this.#notification(frame.method, frame.params, routing);
  }

  #response(frame: Record<string, unknown>): void {
    const error = isErrorObject(frame.error) ? frame.error : undefined;
    const pending =
      typeof frame.id === "number" ? this.#settle(frame.id) : undefined;
    if (error !== undefined && error.code === errorCode.unsupportedVersion) {
      const data = isUnsupportedVersionData(error.data)
        ? error.data
        : { found: PROTOCOL_VERSION, supported: [] };
      pending?.reject(new UnsupportedVersionError(pending.method, error, data));
      this.#problem({ message: describeUnsupportedVersion(data), error });
      return this.#end({
        kind: "unsupported_version",
        data,
        message: error.message,
      });
    }
    if (pending === undefined) {
      // A late answer to a request that timed out needs no report.
      if (error !== undefined) this.#problem({ message: error.message, error });
      return;
    }
    if (error !== undefined)
      pending.reject(new RpcError(pending.method, error));
    else pending.resolve(frame.result);
  }

  #incomingRequest(
    id: Id,
    method: string,
    params: unknown,
    routing: Routing,
  ): void {
    const answer = (outcome: { result: unknown } | { error: ErrorObject }) => {
      if (this.#state.status !== "open") return;
      this.#send(
        { ...routing, tenant: this.#tenant ?? routing.tenant },
        { jsonrpc: "2.0", id, ...outcome },
      );
    };
    for (const listener of [...(this.#requestObservers.get(method) ?? [])])
      listener(params, routing);
    const handler = this.#requestHandlers.get(method);
    if (handler === undefined) {
      return answer({
        error: {
          code: errorCode.methodNotFound,
          message: `this client does not handle \`${method}\``,
        },
      });
    }
    Promise.resolve()
      .then(() => handler(params, routing))
      .then(
        (result) => answer({ result: result ?? null }),
        (failure: unknown) =>
          answer({
            error:
              failure instanceof RpcError
                ? {
                    code: failure.code,
                    message: failure.message,
                    data: failure.data,
                  }
                : { code: errorCode.internalError, message: String(failure) },
          }),
      );
  }

  #notification(method: string, params: unknown, routing: Routing): void {
    const handlers = this.#notificationHandlers.get(method);
    if (handlers === undefined) return;
    for (const handler of [...handlers]) {
      try {
        handler(params, routing);
      } catch (failure) {
        console.error(`a handler of \`${method}\` failed`, failure);
      }
    }
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isErrorObject(value: unknown): value is ErrorObject {
  return (
    isRecord(value) &&
    typeof value.code === "number" &&
    typeof value.message === "string"
  );
}
