// A development host for the tests that run the real `angelia-daemon`. It
// holds a git repository, an agent directory whose `claude` is a link to
// `angelia-fake-agent`, and the daemon's state directory. The daemon enrolls
// with a join token and dials the coordinator as it does on a real host, and
// every agent it starts replays the transcript the test names.
//
// `ANGELIA_E2E_DAEMON` and `ANGELIA_E2E_FAKE_AGENT` name the binaries, and the
// debug builds in `target/` are the default. `git`, `direnv` and `jj` come
// from `PATH`, and only the repositories a test adds with `jjRepository` need
// `jj`. The repository carries an `.envrc` that only exports a variable, so
// its environment loads through direnv without a Nix build, which the
// `web-e2e` check cannot run in its sandbox. A host made with `remote` also
// holds a bare repository the repository names as `origin`, which a landing
// reads its target from under ADR 0090.
import { type ChildProcess, execFile, spawn } from "node:child_process";
import {
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import { type Connect, ProtocolClient } from "@angelia/client";
import type { DaemonId, Repository } from "@angelia/protocol";

import type { Coordinator } from "./coordinator.ts";
import { ownerToken, post } from "./tasks.ts";

const run = promisify(execFile);

const target = resolve(import.meta.dirname, "../../../target/debug");
/** The `angelia-daemon` the tests run. */
export const daemonBinary =
  process.env.ANGELIA_E2E_DAEMON ?? join(target, "angelia-daemon");
const fakeAgent =
  process.env.ANGELIA_E2E_FAKE_AGENT ?? join(target, "angelia-fake-agent");
const stateRoot = process.env.ANGELIA_E2E_STATE_ROOT ?? tmpdir();

/** The content of the repository's `.envrc`. */
export const ENVRC = "export ANGELIA_E2E=1\n";

const NodeWebSocket = WebSocket as unknown as new (
  url: string,
  init: { headers: Record<string, string> },
) => WebSocket;

export class Host {
  /** The repository the daemon registers, with one commit on `main`. */
  readonly repository: string;
  /** The bare repository that is `origin` of the repository, when made with one. */
  readonly remote: string;
  readonly #dir: string;
  readonly #name: string;
  readonly #transcript: string;
  #child: ChildProcess | undefined;
  #exited: Promise<void> = Promise.resolve();
  #log = "";

  private constructor(dir: string, name: string, transcript: string) {
    this.#dir = dir;
    this.#name = name;
    this.#transcript = transcript;
    this.repository = join(dir, "repos", "app");
    this.remote = join(dir, "remote.git");
  }

  /**
   * A host whose agents replay `transcript`, with a git repository holding a
   * README and the `.envrc`. With `remote`, `main` is pushed to a bare
   * repository named `origin`.
   */
  static async create(
    transcript: string,
    name = "dev-01",
    { remote = false }: { remote?: boolean } = {},
  ): Promise<Host> {
    const dir = await mkdtemp(join(stateRoot, "angelia-host-"));
    const host = new Host(dir, name, resolve(transcript));
    await mkdir(join(dir, "home"));
    await mkdir(join(dir, "agents"));
    await symlink(fakeAgent, join(dir, "agents", "claude"));
    await mkdir(host.repository, { recursive: true });
    await writeFile(join(host.repository, "README.md"), "# app\n");
    await writeFile(join(host.repository, ".envrc"), ENVRC);
    await host.#commit(host.repository);
    if (remote) {
      await host.#git(
        "init",
        "--quiet",
        "--bare",
        "--initial-branch=main",
        host.remote,
      );
      await host.#git("remote", "add", "origin", host.remote);
      await host.#git("push", "--quiet", "origin", "main");
    }
    return host;
  }

  /**
   * Another git repository on the host, with a README on `main`, which the
   * daemon does not register. It resolves with the path with symbolic links
   * resolved, as the daemon reports it.
   */
  async gitRepository(name: string): Promise<string> {
    const path = join(this.#dir, "repos", name);
    await mkdir(path, { recursive: true });
    await writeFile(join(path, "README.md"), `# ${name}\n`);
    await this.#commit(path);
    return realpath(path);
  }

  /** A jj repository that is not colocated with git, which ADR 0055 refuses. */
  async jjRepository(name: string): Promise<string> {
    const path = join(this.#dir, "repos", name);
    await mkdir(path, { recursive: true });
    await run("jj", ["git", "init", "--no-colocate", "--quiet"], {
      cwd: path,
      env: this.#env,
    });
    return realpath(path);
  }

  /** The registry the daemon keeps in `repositories.json` under ADR 0055. */
  async registry(): Promise<Repository[]> {
    const text = await readFile(
      join(this.#dir, "state", "repositories.json"),
      "utf8",
    );
    return (JSON.parse(text) as { repositories: Repository[] }).repositories;
  }

  /** The full id of the commit `reference` names on the remote. */
  async remoteTip(reference = "refs/heads/main"): Promise<string> {
    const tip = await this.#git(
      "--git-dir",
      this.remote,
      "rev-parse",
      reference,
    );
    return tip.trim();
  }

  /** Everything the daemon and its agents wrote to standard output and error. */
  get log(): string {
    return this.#log;
  }

  /** The workspace the daemon creates for `task` under ADR 0057. */
  workspace(task: string): string {
    return join(this.#dir, "state", "workspaces", task);
  }

  /**
   * Enrolls the daemon, starts it, waits until the coordinator routes to it
   * and registers the repository. The owner must exist.
   */
  async start(coordinator: Coordinator): Promise<Repository> {
    const token = await ownerToken(coordinator);
    const api = `${coordinator.url}/api/v1`;
    const minted = await post<{ token: string }>(
      `${api}/daemons/join-tokens`,
      {},
      token,
    );
    const joinFile = join(this.#dir, "join-token");
    await writeFile(joinFile, `${minted.token}\n`, { mode: 0o600 });

    const home = join(this.#dir, "home");
    const child = spawn(
      daemonBinary,
      [
        "run",
        `--coordinator=${coordinator.url}`,
        `--join-token-file=${joinFile}`,
        `--agent-dir=${join(this.#dir, "agents")}`,
        `--state-dir=${join(this.#dir, "state")}`,
        `--name=${this.#name}`,
      ],
      {
        env: {
          PATH: process.env.PATH,
          HOME: home,
          XDG_CONFIG_HOME: join(home, ".config"),
          XDG_DATA_HOME: join(home, ".local", "share"),
          XDG_CACHE_HOME: join(home, ".cache"),
          ANGELIA_FAKE_AGENT_TRANSCRIPT: this.#transcript,
        },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    this.#child = child;
    child.stdout.on("data", (chunk: Buffer) => (this.#log += chunk.toString()));
    child.stderr.on("data", (chunk: Buffer) => (this.#log += chunk.toString()));
    this.#exited = new Promise((done) => child.once("exit", () => done()));

    const client = await connect(coordinator, token);
    try {
      const daemon = await this.#enrolled(api, token);
      await reachable(client, daemon);
      return await client.request(
        "repository/register",
        { path: this.repository },
        { daemon },
      );
    } finally {
      // A connected client without a handler for `approval/request` answers
      // it with method not found, and the daemon takes the first answer, so
      // this client leaves before any turn starts.
      client.stop();
    }
  }

  /** Stops the daemon with SIGTERM, which stops its agents first. */
  async stop(): Promise<void> {
    const child = this.#child;
    if (child === undefined) return;
    this.#child = undefined;
    child.kill("SIGTERM");
    const killer = setTimeout(() => child.kill("SIGKILL"), 10_000);
    await this.#exited;
    clearTimeout(killer);
  }

  async dispose(): Promise<void> {
    await this.stop();
    await rm(this.#dir, { recursive: true, force: true });
  }

  /** Waits until the daemon named by this host has enrolled. */
  async #enrolled(api: string, token: string): Promise<DaemonId> {
    const deadline = Date.now() + 60_000;
    while (Date.now() < deadline) {
      if (this.#child?.exitCode != null)
        throw new Error(`the daemon exited at start:\n${this.#log}`);
      const answer = await fetch(`${api}/daemons`, {
        headers: { authorization: `Bearer ${token}` },
      });
      const { daemons } = (await answer.json()) as {
        daemons: { id: DaemonId; name: string | null }[];
      };
      const found = daemons.find((daemon) => daemon.name === this.#name);
      if (found !== undefined) return found.id;
      await new Promise((done) => setTimeout(done, 100));
    }
    throw new Error(`the daemon did not enroll within 60 s:\n${this.#log}`);
  }

  /** Makes `path` a git repository holding its files in one commit on `main`. */
  async #commit(path: string): Promise<void> {
    const git = (...args: string[]) =>
      run("git", args, { cwd: path, env: this.#env });
    await git("init", "--quiet", "--initial-branch=main");
    await git("add", ".");
    await git("commit", "--quiet", "--message=Start.");
  }

  async #git(...args: string[]): Promise<string> {
    const { stdout } = await run("git", args, {
      cwd: this.repository,
      env: this.#env,
    });
    return stdout;
  }

  get #env(): NodeJS.ProcessEnv {
    return {
      PATH: process.env.PATH,
      HOME: join(this.#dir, "home"),
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_AUTHOR_NAME: "Angelia Test",
      GIT_AUTHOR_EMAIL: "test@angelia.invalid",
      GIT_COMMITTER_NAME: "Angelia Test",
      GIT_COMMITTER_EMAIL: "test@angelia.invalid",
    };
  }
}

/** A protocol client of the owner, with the session token as a bearer. */
async function connect(
  coordinator: Coordinator,
  token: string,
): Promise<ProtocolClient> {
  const api = `${coordinator.url}/api/v1`;
  const status = (await (await fetch(`${api}/status`)).json()) as {
    tenant: string;
  };
  const open: Connect = (url, events) => {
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
    connect: open,
  });
  client.start(status.tenant);
  return client;
}

/** Waits until the coordinator routes to `daemon`, which dials after it enrolls. */
async function reachable(
  client: ProtocolClient,
  daemon: DaemonId,
): Promise<void> {
  const deadline = Date.now() + 60_000;
  for (;;) {
    try {
      await client.request("repository/list", {}, { daemon });
      return;
    } catch (error) {
      if (Date.now() > deadline) throw error;
      await new Promise((done) => setTimeout(done, 100));
    }
  }
}
