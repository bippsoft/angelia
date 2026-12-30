import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { RepositoryRegisterParams } from "@angelia/protocol";

import { errorCode, RpcError } from "./errors.ts";
import type { Requester } from "./new-task.ts";
import {
  parsePackages,
  registerRepository,
  registrationFailure,
  registrationParams,
} from "./repository.ts";

const refused = (code: number, message: string, data?: unknown) =>
  new RpcError("repository/register", { code, message, data });

describe("registrationParams", () => {
  test("splits packages on spaces, commas and new lines", () => {
    assert.deepEqual(parsePackages(" python3,  hello\njq ,"), [
      "python3",
      "hello",
      "jq",
    ]);
    assert.deepEqual(parsePackages("  "), []);
  });

  test("leaves out an empty shell and an empty package list", () => {
    assert.deepEqual(
      registrationParams({ path: " /src/app ", shell: " ", packages: "" }),
      { path: "/src/app" },
    );
    assert.deepEqual(
      registrationParams({
        path: "/src/app",
        shell: "ci",
        packages: "python3Packages.requests hello",
      }),
      {
        path: "/src/app",
        shell: "ci",
        packages: ["python3Packages.requests", "hello"],
      },
    );
  });
});

test("registerRepository sends the params to the daemon named", async () => {
  const calls: unknown[] = [];
  const client = {
    request: (method: string, params: unknown, options: unknown) => {
      calls.push({ method, params, options });
      return Promise.resolve({ id: "re-1", path: "/src/app", vcs: "git" });
    },
  } as unknown as Requester;
  const repository = await registerRepository(client, "da-1", {
    path: "/src/app",
    shell: "",
    packages: "hello",
  });
  assert.equal(repository.id, "re-1");
  assert.deepEqual(calls, [
    {
      method: "repository/register",
      params: { path: "/src/app", packages: ["hello"] },
      options: { daemon: "da-1" },
    },
  ]);
});

describe("registrationFailure", () => {
  const sent: RepositoryRegisterParams = {
    path: "/src/app",
    shell: "1ci",
    packages: ["a..b"],
  };

  test("puts a refusal beside the path with its command", () => {
    const command = "jj -R /src/app git colocation enable";
    assert.deepEqual(
      registrationFailure(
        refused(
          errorCode.repositoryRefused,
          `the jj repository at /src/app is not colocated with git, so run \`${command}\` and register it again`,
          { command },
        ),
        sent,
      ),
      {
        field: "path",
        message: `the jj repository at /src/app is not colocated with git, so run \`${command}\` and register it again`,
        command,
      },
    );
    assert.equal(
      registrationFailure(
        refused(errorCode.repositoryRefused, "git 2.30.0 is older than 2.42"),
        sent,
      ).command,
      undefined,
    );
  });

  test("names the field whose value invalid params quote", () => {
    const field = (message: string, params = sent) =>
      registrationFailure(refused(errorCode.invalidParams, message), params)
        .field;
    assert.equal(field("`1ci` is not a devShell name"), "shell");
    assert.equal(field("`a..b` is not a nixpkgs attribute path"), "packages");
    assert.equal(
      field("the path `src/app` is not absolute", { path: "src/app" }),
      "path",
    );
  });

  test("puts an unreachable daemon beside the daemon", () => {
    assert.deepEqual(
      registrationFailure(
        refused(errorCode.daemonUnavailable, "daemon unavailable"),
        sent,
      ),
      {
        field: "daemon",
        message: "The daemon is not connected.",
        command: undefined,
      },
    );
    assert.equal(
      registrationFailure(refused(errorCode.methodNotFound, "x"), sent).message,
      "This daemon does not handle `repository/register`.",
    );
  });

  test("leaves any other failure to the form", () => {
    assert.equal(
      registrationFailure(
        refused(errorCode.internalError, "cannot write repositories.json"),
        sent,
      ).field,
      undefined,
    );
    assert.equal(registrationFailure(new Error("lost"), sent).field, undefined);
  });
});
