import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";

import { backoffDelay, DEFAULT_BACKOFF } from "./backoff.ts";
import {
  type ConnectionState,
  type ProtocolProblem,
  ProtocolClient,
} from "./client.ts";
import {
  type CloseReason,
  ConnectionClosedError,
  ConnectionLostError,
  RequestTimeoutError,
  RpcError,
  UnsupportedVersionError,
} from "./errors.ts";
import { fakeConnect } from "./testing.ts";

const SESSION = {
  tenant: "default",
  user_id: "u-1",
  username: "owner",
  expires_at: 1_900_000_000,
};

/** Lets settled promises run their callbacks. */
async function flush(): Promise<void> {
  for (let i = 0; i < 10; i++) await Promise.resolve();
}

function setup(
  options: { diagnose?: () => Promise<CloseReason | undefined> } = {},
) {
  const { connect, sockets } = fakeConnect();
  const client = new ProtocolClient({
    url: "ws://c.example/api/v1/ws",
    connect,
    diagnose: options.diagnose,
    random: () => 0,
  });
  const states: ConnectionState[] = [];
  client.onState((state) => states.push(state));
  const problems: ProtocolProblem[] = [];
  client.onProblem((problem) => problems.push(problem));
  const socket = (index = sockets.length - 1) => {
    const found = sockets[index];
    if (found === undefined) throw new Error(`no socket ${index}`);
    return found;
  };
  return { client, sockets, socket, states, problems };
}

beforeEach(() => {
  mock.timers.enable({ apis: ["setTimeout", "Date"] });
});

afterEach(() => {
  mock.timers.reset();
});

describe("requests", () => {
  test("go out as v1 envelopes for the tenant and match their answers by id", async () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();

    const session = client.request("account/session", {});
    const thread = client.request(
      "thread/read",
      { thread: "th-1" },
      { daemon: "devbox", thread: "th-1" },
    );
    const [first, second] = socket().envelopes();
    assert.deepEqual(first, {
      version: 1,
      routing: { tenant: "default", kind: "account/session" },
      payload: { jsonrpc: "2.0", id: 1, method: "account/session", params: {} },
    });
    assert.deepEqual(second?.routing, {
      tenant: "default",
      kind: "thread/read",
      daemon: "devbox",
      thread: "th-1",
      request: 2,
    });

    // Answers may arrive in any order.
    socket().receive({
      jsonrpc: "2.0",
      id: 2,
      result: { id: "th-1", turns: [] },
    });
    socket().receive({ jsonrpc: "2.0", id: 1, result: SESSION });
    assert.deepEqual(await session, SESSION);
    assert.deepEqual(await thread, { id: "th-1", turns: [] });
  });

  test("reject with the error object of an error answer", async () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    const answer = client.request(
      "turn/start",
      { text: "hi" },
      { daemon: "devbox", thread: "th-1" },
    );
    socket().receive({
      jsonrpc: "2.0",
      id: 1,
      error: { code: -32601, message: "method not found" },
    });
    await assert.rejects(answer, (error: unknown) => {
      assert.ok(error instanceof RpcError);
      assert.equal(error.code, -32601);
      assert.equal(error.method, "turn/start");
      return true;
    });
  });

  test("wait for the connection when made before it opens", async () => {
    const { client, socket } = setup();
    const early = client.request("account/session", {});
    client.start("default");
    assert.equal(socket().sent.length, 0);
    socket().open();
    assert.equal(socket().last().method, "account/session");
    socket().receive({ jsonrpc: "2.0", id: 1, result: SESSION });
    assert.deepEqual(await early, SESSION);
  });

  test("time out without an answer", async () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    const answer = client.request("account/session", {}, { timeoutMs: 1000 });
    mock.timers.tick(1000);
    await assert.rejects(answer, RequestTimeoutError);
  });

  test("report an error answer that matches no request", () => {
    const { client, socket, problems } = setup();
    client.start("default");
    socket().open();
    socket().receive({
      jsonrpc: "2.0",
      id: null,
      error: { code: -32700, message: "not JSON" },
    });
    socket().events.message("{");
    assert.deepEqual(
      problems.map((problem) => problem.message),
      ["not JSON", "the coordinator sent a message that is not JSON"],
    );
  });
});

describe("messages from the daemon", () => {
  test("notifications reach their handlers until they unsubscribe", () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    const seen: unknown[] = [];
    const off = client.on("item/delta", (params, routing) =>
      seen.push([params, routing.thread]),
    );
    const delta = { turn: "tu-1", item: "it-1", text: "lo" };
    const routing = {
      tenant: "default",
      kind: "item/delta",
      daemon: "devbox",
      thread: "th-1",
    };
    socket().receive(
      { jsonrpc: "2.0", method: "item/delta", params: delta },
      routing,
    );
    off();
    socket().receive(
      { jsonrpc: "2.0", method: "item/delta", params: delta },
      routing,
    );
    assert.deepEqual(seen, [[delta, "th-1"]]);
  });

  test("requests are answered by their handler, or with method not found", async () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    const routing = {
      tenant: "default",
      kind: "ask/request",
      daemon: "devbox",
      thread: "th-1",
    };
    socket().receive(
      { jsonrpc: "2.0", id: "d-1", method: "ask/request", params: {} },
      routing,
    );
    await flush();
    assert.deepEqual(socket().envelopes()[0], {
      version: 1,
      routing,
      payload: {
        jsonrpc: "2.0",
        id: "d-1",
        error: {
          code: -32601,
          message: "this client does not handle `ask/request`",
        },
      },
    });

    client.handle("ask/request", () => ({ answers: [] }));
    socket().receive(
      { jsonrpc: "2.0", id: "d-2", method: "ask/request", params: {} },
      routing,
    );
    await flush();
    assert.deepEqual(socket().last(), {
      jsonrpc: "2.0",
      id: "d-2",
      result: { answers: [] },
    });
  });

  test("observers see a daemon request beside its handler until they stop", async () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    const routing = {
      tenant: "default",
      kind: "ask/request",
      daemon: "devbox",
    };
    const seen: unknown[] = [];
    const stop = client.observe("ask/request", (params) => seen.push(params));
    client.handle("ask/request", () => ({ answers: [] }));
    socket().receive(
      { jsonrpc: "2.0", id: "d-1", method: "ask/request", params: { n: 1 } },
      routing,
    );
    await flush();
    assert.deepEqual(seen, [{ n: 1 }]);
    assert.deepEqual(socket().last(), {
      jsonrpc: "2.0",
      id: "d-1",
      result: { answers: [] },
    });
    stop();
    socket().receive(
      { jsonrpc: "2.0", id: "d-2", method: "ask/request", params: { n: 2 } },
      routing,
    );
    await flush();
    assert.deepEqual(seen, [{ n: 1 }]);
  });
});

describe("reconnecting", () => {
  test("backs off exponentially up to the ceiling", () => {
    const delays = [1, 2, 3, 4, 7, 8, 20].map((attempt) =>
      backoffDelay(DEFAULT_BACKOFF, attempt, () => 0),
    );
    assert.deepEqual(delays, [500, 1000, 2000, 4000, 30_000, 30_000, 30_000]);
    // Jitter takes up to half of the wait away.
    assert.equal(
      backoffDelay(DEFAULT_BACKOFF, 1, () => 0.999),
      250,
    );
  });

  test("retries after a drop and fails what was in flight", async () => {
    const { client, socket, sockets, states } = setup();
    client.start("default");
    socket().open();
    const inFlight = client.request("account/session", {});
    socket().drop(1001);
    await assert.rejects(inFlight, ConnectionLostError);
    assert.deepEqual(client.state, {
      status: "waiting",
      attempt: 1,
      retryAt: 500,
    });

    mock.timers.tick(499);
    assert.equal(sockets.length, 1);
    mock.timers.tick(1);
    assert.equal(sockets.length, 2);

    // A refused attempt doubles the wait.
    socket().drop(1006);
    assert.deepEqual(client.state, {
      status: "waiting",
      attempt: 2,
      retryAt: 1500,
    });
    client.retryNow();
    assert.equal(sockets.length, 3);
    socket().open();
    assert.deepEqual(
      states.map((state) => state.status),
      [
        "connecting",
        "open",
        "waiting",
        "connecting",
        "waiting",
        "connecting",
        "open",
      ],
    );
  });

  test("replays subscriptions in order after reconnecting, before queued requests", async () => {
    const { client, socket } = setup();
    const results: unknown[] = [];
    client.subscribe({
      method: "account/session",
      params: {},
      onResult: (session) => results.push(session.username),
    });
    const second = client.subscribe({
      method: "thread/read",
      params: { thread: "th-1" },
      daemon: "devbox",
      thread: "th-1",
    });
    client.start("default");
    socket().open();
    assert.deepEqual(
      socket()
        .envelopes()
        .map((envelope) => envelope.payload.method),
      ["account/session", "thread/read"],
    );
    socket().receive({ jsonrpc: "2.0", id: 1, result: SESSION });
    await flush();

    socket().drop(1001);
    second();
    const queued = client.request("account/session", {});
    mock.timers.tick(500);
    socket().open();
    const sent = socket().envelopes();
    assert.deepEqual(
      sent.map((envelope) => [envelope.payload.method, envelope.payload.id]),
      [
        ["account/session", 4],
        ["account/session", 3],
      ],
    );
    socket().receive({ jsonrpc: "2.0", id: 4, result: SESSION });
    socket().receive({ jsonrpc: "2.0", id: 3, result: SESSION });
    assert.deepEqual(await queued, SESSION);
    await flush();
    assert.deepEqual(results, ["owner", "owner"]);
    assert.deepEqual(
      client.subscriptions().map((subscription) => subscription.method),
      ["account/session"],
    );
  });

  test("a subscription made while open is sent at once", () => {
    const { client, socket } = setup();
    client.start("default");
    socket().open();
    client.subscribe({ method: "account/session", params: {} });
    assert.equal(socket().last().method, "account/session");
  });

  test("a refused upgrade ends the connection when the diagnosis names a reason", async () => {
    const { client, socket, sockets } = setup({
      diagnose: () =>
        Promise.resolve({ kind: "unauthenticated", message: "log in first" }),
    });
    const waiting = client.request("account/session", {});
    client.start("default");
    socket().drop(1006);
    await flush();
    assert.deepEqual(client.state, {
      status: "closed",
      reason: { kind: "unauthenticated", message: "log in first" },
    });
    await assert.rejects(waiting, ConnectionClosedError);
    mock.timers.tick(60_000);
    assert.equal(sockets.length, 1);
  });

  test("an unreachable coordinator keeps the retries going", async () => {
    const { client, socket } = setup({
      diagnose: () => Promise.resolve(undefined),
    });
    client.start("default");
    socket().drop(1006);
    await flush();
    assert.equal(client.state.status, "waiting");
  });
});

describe("ending", () => {
  for (const [code, kind] of [
    [4001, "session_expired"],
    [4002, "logged_out"],
  ] as const) {
    test(`close code ${code} ends the connection as ${kind}`, async () => {
      const { client, socket, sockets } = setup();
      client.start("default");
      socket().open();
      const opened = client.request("account/session", {});
      socket().drop(code, kind);
      await assert.rejects(opened, ConnectionLostError);
      assert.deepEqual(client.state, { status: "closed", reason: { kind } });
      mock.timers.tick(60_000);
      assert.equal(sockets.length, 1);
      await assert.rejects(
        client.request("account/session", {}),
        ConnectionClosedError,
      );
    });
  }

  test("an unsupported-version answer ends the connection with its data", async () => {
    const { client, socket, problems } = setup();
    client.start("default");
    socket().open();
    const answer = client.request("account/session", {});
    const other = client.request("account/session", {});
    socket().receive({
      jsonrpc: "2.0",
      id: 1,
      error: {
        code: -32000,
        message: "unsupported protocol version 2",
        data: { found: 2, supported: [1] },
      },
    });
    await assert.rejects(answer, (error: unknown) => {
      assert.ok(error instanceof UnsupportedVersionError);
      assert.deepEqual(error.versions, { found: 2, supported: [1] });
      return true;
    });
    await assert.rejects(other, ConnectionClosedError);
    assert.deepEqual(client.state, {
      status: "closed",
      reason: {
        kind: "unsupported_version",
        data: { found: 2, supported: [1] },
        message: "unsupported protocol version 2",
      },
    });
    assert.equal(socket().closedWith?.code, 1000);
    assert.match(
      problems[0]?.message ?? "",
      /refused protocol version 2 and speaks version 1/,
    );
  });

  test("stop fails what is outstanding, and start connects again", async () => {
    const { client, socket, sockets } = setup();
    client.start("default");
    socket().open();
    const outstanding = client.request("account/session", {});
    client.stop();
    await assert.rejects(outstanding, ConnectionClosedError);
    assert.deepEqual(socket().closedWith, { code: 1000, reason: "stopped" });
    // The closed socket's own close event changes nothing.
    socket().drop(1000);
    assert.deepEqual(client.state, {
      status: "closed",
      reason: { kind: "stopped" },
    });

    client.start("default");
    assert.equal(sockets.length, 2);
    socket().open();
    assert.equal(client.state.status, "open");
  });

  test("a transport that throws on open ends the connection", async () => {
    const client = new ProtocolClient({
      url: "not a url",
      connect: () => {
        throw new SyntaxError("the URL is malformed");
      },
    });
    const answer = client.request("account/session", {});
    client.start("default");
    assert.deepEqual(client.state, {
      status: "closed",
      reason: { kind: "transport", message: "the URL is malformed" },
    });
    await assert.rejects(answer, ConnectionClosedError);
  });

  test("opened resolves on open and rejects on a final close", async () => {
    const { client, socket } = setup();
    client.start("default");
    const opened = client.opened();
    socket().open();
    await opened;
    socket().drop(4001);
    await assert.rejects(client.opened(), ConnectionClosedError);
  });
});

// The method table decides what a client may send and handle.
export function typeChecks(client: ProtocolClient): void {
  // @ts-expect-error The daemon sends `approval/request`.
  void client.request("approval/request", {});
  // @ts-expect-error A client handles only what the daemon sends.
  client.handle("turn/start", () => ({ turn: "tu-1" }));
  // @ts-expect-error `turn/start` takes `text`.
  client.subscribe({ method: "turn/start", params: {} });
}
