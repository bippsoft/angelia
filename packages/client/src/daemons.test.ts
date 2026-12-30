import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";

import {
  daemonInvocation,
  daemonState,
  JOIN_TOKEN_FILE,
  shellQuote,
} from "./daemons.ts";
import { ApiError, CoordinatorApi, type DaemonInfo } from "./http.ts";

function daemon(change: Partial<DaemonInfo> = {}): DaemonInfo {
  return {
    id: "da-1",
    tenant: "default",
    name: "dev-01",
    enrolled_by: "u-1",
    enrolled_at: 1,
    revoked_at: null,
    connected: false,
    ...change,
  };
}

describe("daemonState", () => {
  test("a revoked daemon is revoked whatever its connection says", () => {
    assert.equal(daemonState(daemon({ revoked_at: 2 })), "revoked");
    assert.equal(
      daemonState(daemon({ revoked_at: 2, connected: true })),
      "revoked",
    );
  });

  test("a live daemon is connected or not", () => {
    assert.equal(daemonState(daemon({ connected: true })), "connected");
    assert.equal(daemonState(daemon()), "disconnected");
  });
});

describe("daemonInvocation", () => {
  const token = "agj_abc-DEF_123";

  test("writes the token to a file and runs the daemon against it", () => {
    assert.equal(
      daemonInvocation(token, "https://c.example:8470", "dev-01"),
      [
        "(umask 077 && printf '%s\\n' agj_abc-DEF_123 > join-token)",
        'angelia-daemon run --coordinator=https://c.example:8470 --join-token-file="$PWD/join-token" --state-dir="$PWD/angelia-daemon" --name=dev-01',
      ].join("\n"),
    );
  });

  test("leaves out an empty name and names an unknown address", () => {
    const [, run] = daemonInvocation(token, undefined, "  ").split("\n");
    assert.equal(
      run,
      'angelia-daemon run --coordinator=COORDINATOR_URL --join-token-file="$PWD/join-token" --state-dir="$PWD/angelia-daemon"',
    );
  });

  test("quotes a name the shell would split", () => {
    assert.match(
      daemonInvocation(token, "http://h", "it's a host"),
      / --name='it'\\''s a host'$/,
    );
  });

  test("the first line writes the token alone to a file only its owner reads", () => {
    const dir = mkdtempSync(join(tmpdir(), "angelia-invocation-"));
    try {
      const [write] = daemonInvocation(token, "http://h").split("\n");
      execFileSync("sh", ["-c", write ?? ""], { cwd: dir });
      const file = join(dir, JOIN_TOKEN_FILE);
      assert.equal(readFileSync(file, "utf8"), `${token}\n`);
      assert.equal(statSync(file).mode & 0o777, 0o600);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("shellQuote", () => {
  test("keeps a plain word and quotes anything else", () => {
    assert.equal(
      shellQuote("http://127.0.0.1:8470/"),
      "http://127.0.0.1:8470/",
    );
    assert.equal(shellQuote("a b"), "'a b'");
    assert.equal(shellQuote("$(x)"), "'$(x)'");
  });
});

describe("the daemon endpoints", () => {
  function api(answer: Response) {
    const calls: { url: string; init: RequestInit | undefined }[] = [];
    // `CoordinatorApi` passes the URL as a string.
    const fetcher = (url: string | URL | Request, init?: RequestInit) => {
      calls.push({ url: url as string, init });
      return Promise.resolve(answer);
    };
    return { api: new CoordinatorApi("http://c", fetcher), calls };
  }

  test("minting posts to the join token path", async () => {
    const minted = { token: "agj_x", id: "jt-1", expires_at: 3600 };
    const { api: coordinator, calls } = api(
      new Response(JSON.stringify(minted), { status: 201 }),
    );
    assert.deepEqual(await coordinator.mintJoinToken(), minted);
    assert.equal(calls[0]?.url, "http://c/api/v1/daemons/join-tokens");
    assert.equal(calls[0]?.init?.method, "POST");
  });

  test("revoking posts to the daemon's revoke path and takes the empty answer", async () => {
    const { api: coordinator, calls } = api(
      new Response(null, { status: 204 }),
    );
    assert.equal(await coordinator.revokeDaemon("da/1"), undefined);
    assert.equal(calls[0]?.url, "http://c/api/v1/daemons/da%2F1/revoke");
    assert.equal(calls[0]?.init?.method, "POST");
  });

  test("a refusal of the owner's permission is an ApiError with its code", async () => {
    const { api: coordinator } = api(
      new Response(
        JSON.stringify({ error: "forbidden", message: "not the owner" }),
        { status: 403 },
      ),
    );
    await assert.rejects(
      coordinator.daemons(),
      (error) =>
        error instanceof ApiError &&
        error.status === 403 &&
        error.code === "forbidden",
    );
  });
});
