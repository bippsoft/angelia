// A daemon stand-in for the task creation tests. It enrolls with a join
// token, dials the coordinator's daemon WebSocket with its daemon token as
// the real daemon of ADR 0047 does, and answers each routed request from a
// handler the test sets. An answer keeps the routing of its request, and a
// notification drops `client` and `request`, so the coordinator passes it to
// every client of the tenant.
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

type Handler = (params: Record<string, unknown>, received: Received) => unknown;

interface Envelope {
  version: number;
  routing: Record<string, unknown>;
  payload: {
    id?: unknown;
    method?: string;
    params?: Record<string, unknown>;
  };
}

const NodeWebSocket = WebSocket as unknown as new (
  url: string,
  init: { headers: Record<string, string> },
) => WebSocket;

export class FakeDaemon {
  readonly id: DaemonId;
  readonly received: Received[] = [];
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
   * id and its `routing.request`, as `signing/request` uses its nonce.
   */
  request(method: string, params: unknown, id: string): void {
    this.#send(
      { tenant: this.#tenant, daemon: this.id, kind: method, request: id },
      { jsonrpc: "2.0", id, method, params },
    );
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
      answer = { result: (await handler(received.params, received)) ?? null };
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
