// A second client that creates and moves tasks through the protocol, so the
// page under test sees the `task/changed` pushes a real coordinator sends.
// It logs in as the owner over HTTP, enrolls a daemon with a join token,
// and speaks JSON-RPC with the session token as a bearer, as the desktop app
// of ADR 0053 does.
import {
  type Connect,
  errorCode,
  ProtocolClient,
  RpcError,
} from "@angelia/client";
import type {
  ApprovalRule,
  DaemonId,
  Task,
  TaskState,
} from "@angelia/protocol";

import { type Coordinator, PASSWORD } from "./coordinator.ts";

export async function post<T>(
  url: string,
  body: unknown,
  token?: string,
): Promise<T> {
  const answer = await fetch(url, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      ...(token === undefined ? {} : { authorization: `Bearer ${token}` }),
    },
    body: JSON.stringify(body),
  });
  if (!answer.ok)
    throw new Error(`${url} answered ${answer.status}: ${await answer.text()}`);
  return (await answer.json()) as T;
}

/** Logs in as the owner over HTTP and returns the session token. */
export async function ownerToken(coordinator: Coordinator): Promise<string> {
  const { token } = await post<{ token: string }>(
    `${coordinator.url}/api/v1/login`,
    { username: "owner", password: PASSWORD },
  );
  return token;
}

/** Node's WebSocket, which takes headers beside the standard arguments. */
const NodeWebSocket = WebSocket as unknown as new (
  url: string,
  init: { headers: Record<string, string> },
) => WebSocket;

export class TaskDriver {
  readonly daemon: DaemonId;
  readonly #client: ProtocolClient;

  private constructor(client: ProtocolClient, daemon: DaemonId) {
    this.#client = client;
    this.daemon = daemon;
  }

  /** Enrolls a daemon and connects. The owner must exist. */
  static async connect(coordinator: Coordinator): Promise<TaskDriver> {
    const api = `${coordinator.url}/api/v1`;
    const token = await ownerToken(coordinator);
    const join = await post<{ token: string }>(
      `${api}/daemons/join-tokens`,
      {},
      token,
    );
    const enrolled = await post<{ daemon_id: DaemonId; tenant: string }>(
      `${api}/daemon/enroll`,
      { join_token: join.token, name: "e2e" },
    );
    const connect: Connect = (url, events) => {
      const socket = new NodeWebSocket(url, {
        headers: { authorization: `Bearer ${token}` },
      });
      socket.onopen = () => events.open();
      socket.onmessage = (event) => events.message(event.data);
      socket.onclose = (event) => events.close(event.code, event.reason);
      return {
        send: (text) => socket.send(text),
        close: (code, reason) => socket.close(code, reason),
      };
    };
    const client = new ProtocolClient({
      url: `${api.replace(/^http/, "ws")}/ws`,
      connect,
    });
    client.start(enrolled.tenant);
    return new TaskDriver(client, enrolled.daemon_id);
  }

  /** Creates a task, on the driver's own daemon unless `daemon` names another. */
  create(
    repository: string,
    agent = "claude",
    daemon: DaemonId = this.daemon,
  ): Promise<Task> {
    return this.#client.request("task/create", {
      daemon,
      repository,
      agent,
    });
  }

  /** Records the workspace of a task, as the preparation of ADR 0068 does. */
  setWorkspace(task: Task, workspace: string): Promise<Task> {
    return this.#client.request("task/update", { task: task.id, workspace });
  }

  /** Moves a task through each state in turn and returns it after the last. */
  async move(task: Task, ...states: TaskState[]): Promise<Task> {
    let moved = task;
    for (const state of states)
      moved = await this.#client.request("task/update", {
        task: moved.id,
        state,
      });
    return moved;
  }

  /**
   * Waits until the coordinator routes to `daemon`, since a daemon socket
   * that just opened may not be registered yet.
   */
  async reachable(daemon: DaemonId): Promise<void> {
    const deadline = Date.now() + 10_000;
    for (;;) {
      try {
        await this.#client.request("repository/list", {}, { daemon });
        return;
      } catch (error) {
        if (Date.now() > deadline) throw error;
        await new Promise((done) => setTimeout(done, 50));
      }
    }
  }

  /** The tenant's approval rules under ADR 0081, oldest first. */
  async rules(): Promise<ApprovalRule[]> {
    return (await this.#client.request("rule/list", {})).rules;
  }

  /** Waits until the coordinator answers for `daemon` with -32001. */
  async unreachable(daemon: DaemonId): Promise<void> {
    const deadline = Date.now() + 10_000;
    for (;;) {
      try {
        await this.#client.request("repository/list", {}, { daemon });
      } catch (error) {
        if (
          error instanceof RpcError &&
          error.code === errorCode.daemonUnavailable
        )
          return;
      }
      if (Date.now() > deadline)
        throw new Error(`the daemon ${daemon} stayed reachable`);
      await new Promise((done) => setTimeout(done, 50));
    }
  }

  close(): void {
    this.#client.stop();
  }
}
