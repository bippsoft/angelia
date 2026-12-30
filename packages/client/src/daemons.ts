// What the Daemons section of Settings shows under ADR 0093, from the owner's
// endpoints of ADR 0045. A minted join token is shown once with the command
// that enrolls a host with it, and each listed daemon has one state.
import type { DaemonInfo } from "./http.ts";

/** Where a listed daemon stands. */
export type DaemonState = "connected" | "disconnected" | "revoked";

export function daemonState(daemon: DaemonInfo): DaemonState {
  if (daemon.revoked_at !== null) return "revoked";
  return daemon.connected ? "connected" : "disconnected";
}

/** The file the shown command writes the join token to. */
export const JOIN_TOKEN_FILE = "join-token";

/** Quotes `text` as one word for a POSIX shell. */
export function shellQuote(text: string): string {
  return /^[\w@%+=:,./-]+$/.test(text)
    ? text
    : `'${text.replaceAll("'", `'\\''`)}'`;
}

/** The directory, beside the token file, that keeps the daemon token. */
export const STATE_DIR = "angelia-daemon";

/**
 * The commands that enroll a host with `token` and keep it connected to
 * `coordinator`, run from one directory of that host. The first writes the
 * token to a file only its owner reads, since `angelia-daemon run` takes the
 * token from a file and never from an argument. The daemon takes absolute
 * paths alone, so both name `$PWD`, and the daemon token lives in
 * `angelia-daemon` beside the token file. Without a known address the second command
 * names `COORDINATOR_URL`, and an empty `name` leaves the daemon unnamed.
 */
export function daemonInvocation(
  token: string,
  coordinator: string | undefined,
  name = "",
): string {
  const url =
    coordinator === undefined ? "COORDINATOR_URL" : shellQuote(coordinator);
  const run = [
    "angelia-daemon run",
    `--coordinator=${url}`,
    `--join-token-file="$PWD/${JOIN_TOKEN_FILE}"`,
    `--state-dir="$PWD/${STATE_DIR}"`,
  ];
  if (name.trim() !== "") run.push(`--name=${shellQuote(name.trim())}`);
  return [
    `(umask 077 && printf '%s\\n' ${shellQuote(token)} > ${JOIN_TOKEN_FILE})`,
    run.join(" "),
  ].join("\n");
}
