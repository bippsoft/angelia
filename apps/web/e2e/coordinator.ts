// Runs a real `angelia-coordinator` that serves the built web app, one per
// test, with its own state directory, port and bootstrap token.
//
// `ANGELIA_E2E_COORDINATOR` names the binary and `ANGELIA_E2E_WEB_DIR` the
// web build. With passkeys the relying party is `localhost`, since a browser
// refuses an IP address as a relying party id, so those tests load the page
// from `localUrl`. Without them the debug build in `target/` and `apps/web/dist`
// are used, which `just apps::e2e` builds first.
//
// `ANGELIA_E2E_STATE_ROOT` names the directory that holds each coordinator's
// state, and the system temporary directory is the default. The `web-e2e`
// check points it at a tmpfs on Linux. SQLite syncs its write-ahead log at
// every commit, and on a disk that other builds are filling, one sync of a
// login's session row took 8 s and failed the 5 s wait for the shell.
import { type ChildProcess, spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { type AddressInfo, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

/** A configured bootstrap token, so a test can type it into the setup screen. */
export const BOOTSTRAP_TOKEN = "agb_playwright_0123456789abcdef0123456789";

export const PASSWORD = "correct horse battery staple";

const binary =
  process.env.ANGELIA_E2E_COORDINATOR ??
  resolve(import.meta.dirname, "../../../target/debug/angelia-coordinator");
const webDir =
  process.env.ANGELIA_E2E_WEB_DIR ?? resolve(import.meta.dirname, "../dist");
const stateRoot = process.env.ANGELIA_E2E_STATE_ROOT ?? tmpdir();

async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address() as AddressInfo;
  await new Promise<void>((done) => server.close(() => done()));
  return port;
}

export class Coordinator {
  readonly url: string;
  /** The same coordinator by the name `localhost`, the passkey origin. */
  readonly localUrl: string;
  readonly #dir: string;
  readonly #port: number;
  readonly #passkeys: boolean;
  #child: ChildProcess | undefined;
  #exited: Promise<void> = Promise.resolve();
  #log = "";

  private constructor(dir: string, port: number, passkeys: boolean) {
    this.#dir = dir;
    this.#port = port;
    this.#passkeys = passkeys;
    this.url = `http://127.0.0.1:${port}`;
    this.localUrl = `http://localhost:${port}`;
  }

  /** A coordinator, with passkeys for `localUrl` when `passkeys` is set. */
  static async create({ passkeys = false } = {}): Promise<Coordinator> {
    const dir = await mkdtemp(join(stateRoot, "angelia-e2e-"));
    await writeFile(join(dir, "bootstrap-token"), `${BOOTSTRAP_TOKEN}\n`);
    return new Coordinator(dir, await freePort(), passkeys);
  }

  /** Everything the coordinator wrote to its standard error. */
  get log(): string {
    return this.#log;
  }

  /** Starts the coordinator and waits until it answers on its port. */
  async start(): Promise<void> {
    if (this.#child !== undefined)
      throw new Error("the coordinator is running");
    const child = spawn(binary, [], {
      env: {
        PATH: process.env.PATH,
        HOME: this.#dir,
        ANGELIA_COORDINATOR_STATE_DIR: join(this.#dir, "state"),
        ANGELIA_COORDINATOR_LISTEN_ADDRESS: `127.0.0.1:${this.#port}`,
        ANGELIA_COORDINATOR_BOOTSTRAP_TOKEN_FILE: join(
          this.#dir,
          "bootstrap-token",
        ),
        ANGELIA_WEB_DIR: webDir,
        ...(this.#passkeys
          ? {
              ANGELIA_COORDINATOR_WEBAUTHN__RP_ID: "localhost",
              ANGELIA_COORDINATOR_WEBAUTHN__ORIGINS: this.localUrl,
            }
          : {}),
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    this.#child = child;
    child.stdout.on("data", (chunk: Buffer) => (this.#log += chunk.toString()));
    child.stderr.on("data", (chunk: Buffer) => (this.#log += chunk.toString()));
    this.#exited = new Promise((done) => child.once("exit", () => done()));
    let exited = false;
    void this.#exited.then(() => (exited = true));

    const deadline = Date.now() + 30_000;
    while (Date.now() < deadline) {
      if (exited)
        throw new Error(`the coordinator exited at start:\n${this.#log}`);
      try {
        const answer = await fetch(`${this.url}/api/v1/status`);
        if (answer.ok) return;
      } catch {
        // Not listening yet.
      }
      await new Promise((done) => setTimeout(done, 50));
    }
    throw new Error(
      `the coordinator did not answer within 30 s:\n${this.#log}`,
    );
  }

  /** Stops the coordinator with SIGTERM, as systemd does. */
  async stop(): Promise<void> {
    const child = this.#child;
    if (child === undefined) return;
    this.#child = undefined;
    child.kill("SIGTERM");
    const killer = setTimeout(() => child.kill("SIGKILL"), 10_000);
    await this.#exited;
    clearTimeout(killer);
  }

  async restart(): Promise<void> {
    await this.stop();
    await this.start();
  }

  /** Creates the owner through the API, outside the browser. */
  async bootstrapOwner(): Promise<void> {
    const answer = await fetch(`${this.url}/api/v1/bootstrap`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ token: BOOTSTRAP_TOKEN, password: PASSWORD }),
    });
    if (!answer.ok)
      throw new Error(
        `bootstrap failed with ${answer.status}: ${await answer.text()}`,
      );
  }

  async dispose(): Promise<void> {
    await this.stop();
    await rm(this.#dir, { recursive: true, force: true });
  }
}
