// A daemon stand-in for the task creation tests. It enrolls with a join
// token, dials the coordinator's daemon WebSocket with its daemon token as
// the real daemon of ADR 0047 does, and answers each routed request from a
// handler the test sets. An answer keeps the routing of its request, and a
// notification drops `client` and `request`, so the coordinator passes it to
// every client of the tenant. It keeps each answer a client sends to one of
// its own requests, with the routing the coordinator gave it.
import type { DaemonId, ErrorObject } from "@angelia/protocol";

import type { Coordinator } from "./coordinator.ts";
import { ownerToken, post } from "./tasks.ts";

/** A request the daemon received, with the routing it came under. */
export interface Received {
  method: string;
  params: Record<string, unknown>;
  thread: string | undefined;
}

/** An error answer, which a handler throws. */
export class Refusal extends Error {
  readonly error: ErrorObject;

  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.error = { code, message, ...(data === undefined ? {} : { data }) };
  }
}

/** A client's answer to a request of the daemon, with the routing it came under. */
export interface Answer {
  id: string;
  routing: Record<string, unknown>;
  result: unknown;
  error: ErrorObject | undefined;
}

/**
 * Answers a request. `client` is the client connection the coordinator named
 * in `routing.client`.
 */
type Handler = (
  params: Record<string, unknown>,
  received: Received,
  client: string | undefined,
) => unknown;

interface Envelope {
  version: number;
  routing: Record<string, unknown>;
  payload: {
    id?: unknown;
    method?: string;
    params?: Record<string, unknown>;
    result?: unknown;
    error?: ErrorObject;
  };
}

const NodeWebSocket = WebSocket as unknown as new (
  url: string,
  init: { headers: Record<string, string> },
) => WebSocket;

export class FakeDaemon {
  readonly id: DaemonId;
  readonly received: Received[] = [];
  /** The answers clients sent to the requests of this daemon, in order. */
  readonly answers: Answer[] = [];
  readonly #waiting = new Map<string, ((answer: Answer) => void)[]>();
  readonly #url: string;
  readonly #token: string;
  readonly #tenant: string;
  readonly #handlers = new Map<string, Handler>();
  #socket: WebSocket | undefined;

  private constructor(
    url: string,
    id: DaemonId,
    tenant: string,
    token: string,
  ) {
    this.#url = url;
    this.id = id;
    this.#tenant = tenant;
    this.#token = token;
  }

  /** Enrolls a daemon named `name`. The owner must exist. */
  static async enroll(
    coordinator: Coordinator,
    name: string,
  ): Promise<FakeDaemon> {
    const api = `${coordinator.url}/api/v1`;
    const join = await post<{ token: string }>(
      `${api}/daemons/join-tokens`,
      {},
      await ownerToken(coordinator),
    );
    const enrolled = await post<{
      daemon_id: DaemonId;
      tenant: string;
      token: string;
    }>(`${api}/daemon/enroll`, { join_token: join.token, name });
    return new FakeDaemon(
      `${api.replace(/^http/, "ws")}/daemon`,
      enrolled.daemon_id,
      enrolled.tenant,
      enrolled.token,
    );
  }

  /** Answers `method` with what `handler` returns or throws. */
  handle(method: string, handler: Handler): this {
    this.#handlers.set(method, handler);
    return this;
  }

  /** Opens the daemon connection and waits until it is open. */
  async connect(): Promise<void> {
    const socket = new NodeWebSocket(this.#url, {
      headers: { authorization: `Bearer ${this.#token}` },
    });
    this.#socket = socket;
    socket.onmessage = (event) => void this.#receive(String(event.data));
    await new Promise<void>((opened, failed) => {
      socket.onopen = () => opened();
      socket.onerror = () =>
        failed(new Error("the daemon socket did not open"));
    });
  }

  get tenant(): string {
    return this.#tenant;
  }

  /**
   * Sends a request to the clients of the tenant, with `id` as its JSON-RPC
   * id and its `routing.request`, as `signing/request` uses its nonce, and on
   * `thread` if given. With `client` it reaches that client connection alone.
   */
  request(
    method: string,
    params: unknown,
    id: string,
    thread?: string,
    client?: string,
  ): void {
    this.#send(
      {
        tenant: this.#tenant,
        daemon: this.id,
        kind: method,
        request: id,
        ...(thread === undefined ? {} : { thread }),
        ...(client === undefined ? {} : { client }),
      },
      { jsonrpc: "2.0", id, method, params },
    );
  }

  /**
   * Resolves with the first answer with a result that a client sends to the
   * request `id`. A client without a handler for the method, such as the
   * test's own task driver, answers with method not found, and the answers
   * keep that error too.
   */
  answer(id: string): Promise<Answer> {
    const held = this.answers.find(
      (answer) => answer.id === id && answer.error === undefined,
    );
    if (held !== undefined) return Promise.resolve(held);
    return new Promise((resolve) => {
      const waiting = this.#waiting.get(id) ?? [];
      waiting.push(resolve);
      this.#waiting.set(id, waiting);
    });
  }

  /** Sends a notification to every client of the tenant, on `thread` if given. */
  notify(method: string, params: unknown, thread?: string): void {
    this.#send(
      {
        tenant: this.#tenant,
        daemon: this.id,
        kind: method,
        ...(thread === undefined ? {} : { thread }),
      },
      {
        jsonrpc: "2.0",
        method,
        params,
      },
    );
  }

  close(): void {
    this.#socket?.close(1000, "");
    this.#socket = undefined;
  }

  async #receive(text: string): Promise<void> {
    const { routing, payload } = JSON.parse(text) as Envelope;
    if (payload.method === undefined && typeof payload.id === "string") {
      const answer: Answer = {
        id: payload.id,
        routing,
        result: payload.result,
        error: payload.error,
      };
      this.answers.push(answer);
      if (answer.error !== undefined) return;
      for (const resolve of this.#waiting.get(payload.id) ?? [])
        resolve(answer);
      this.#waiting.delete(payload.id);
      return;
    }
    if (payload.method === undefined || payload.id === undefined) return;
    const received: Received = {
      method: payload.method,
      params: payload.params ?? {},
      thread: routing.thread as string | undefined,
    };
    this.received.push(received);
    const handler = this.#handlers.get(payload.method);
    let answer: Record<string, unknown>;
    try {
      if (handler === undefined)
        throw new Refusal(-32601, `method not found: ${payload.method}`);
      const client = routing.client as string | undefined;
      answer = {
        result: (await handler(received.params, received, client)) ?? null,
      };
    } catch (error) {
      answer = {
        error:
          error instanceof Refusal
            ? error.error
            : { code: -32603, message: String(error) },
      };
    }
    this.#send(routing, { jsonrpc: "2.0", id: payload.id, ...answer });
  }

  #send(routing: Record<string, unknown>, payload: unknown): void {
    this.#socket?.send(JSON.stringify({ version: 1, routing, payload }));
  }
}
