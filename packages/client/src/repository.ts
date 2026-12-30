// Repository registration from a client, under ADR 0055, ADR 0066 and
// ADR 0094. The client sends the path, the devShell name and the fallback
// packages to one daemon, and a refusal names the field it concerns, so a
// form can show the daemon's message beside that field.
import type {
  DaemonId,
  Repository,
  RepositoryRefusedData,
  RepositoryRegisterParams,
} from "@angelia/protocol";

import { errorCode, RpcError } from "./errors.ts";
import { describeError, type Requester } from "./new-task.ts";

/** The fields of the registration form. */
export type RegistrationField = "daemon" | "path" | "shell" | "packages";

/** What the form holds, as the user typed it. */
export interface RegistrationInput {
  path: string;
  /** The devShell name, where an empty string means `default`. */
  shell: string;
  /** Nixpkgs attribute paths separated by spaces, commas or new lines. */
  packages: string;
}

/** Why a registration failed, and the field the message belongs beside. */
export interface RegistrationFailure {
  /** The field it concerns, or `undefined` for the form as a whole. */
  field: RegistrationField | undefined;
  message: string;
  /** A shell command that fixes the refusal, from `RepositoryRefusedData`. */
  command: string | undefined;
}

/** Splits the packages field into attribute paths, in the order typed. */
export function parsePackages(text: string): string[] {
  return text.split(/[\s,]+/).filter((name) => name !== "");
}

/**
 * The params of `repository/register` for `input`. An empty devShell name
 * is left out, so the daemon returns to `default`, and an empty package
 * list empties the list the daemon holds, since a registration replaces
 * both under ADR 0066.
 */
export function registrationParams(
  input: RegistrationInput,
): RepositoryRegisterParams {
  const shell = input.shell.trim();
  const packages = parsePackages(input.packages);
  return {
    path: input.path.trim(),
    ...(shell === "" ? {} : { shell }),
    ...(packages.length === 0 ? {} : { packages }),
  };
}

/** Registers `input` on `daemon` and resolves with what the daemon detected. */
export function registerRepository(
  client: Requester,
  daemon: DaemonId,
  input: RegistrationInput,
): Promise<Repository> {
  return client.request("repository/register", registrationParams(input), {
    daemon,
  });
}

/**
 * The field a failed registration concerns. A refusal of -32002 concerns
 * the path, since the daemon detects the repository there. Invalid params
 * name the value they reject in backticks, and the daemon checks the
 * devShell name, then each package, then the path, so the first sent value
 * the message quotes names the field. The daemon not being connected, or
 * not handling the method, concerns the daemon.
 */
export function registrationFailure(
  error: unknown,
  sent: RepositoryRegisterParams,
): RegistrationFailure {
  const message = describeError(error);
  if (!(error instanceof RpcError))
    return { field: undefined, message, command: undefined };
  if (
    error.code === errorCode.daemonUnavailable ||
    error.code === errorCode.methodNotFound
  )
    return { field: "daemon", message, command: undefined };
  if (error.code === errorCode.repositoryRefused) {
    const data = error.data as RepositoryRefusedData | null | undefined;
    return { field: "path", message, command: data?.command ?? undefined };
  }
  if (error.code === errorCode.invalidParams) {
    const quotes = (value: string) => message.includes(`\`${value}\``);
    const field: RegistrationField =
      typeof sent.shell === "string" && quotes(sent.shell)
        ? "shell"
        : (sent.packages ?? []).some(quotes)
          ? "packages"
          : "path";
    return { field, message, command: undefined };
  }
  return { field: undefined, message, command: undefined };
}
