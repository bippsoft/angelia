// A stand-in for the Tauri IPC of the desktop app of ADR 0053, so the web
// build runs as it does in the app's window, with `isTauri()` true. The
// commands carry requests and the WebSocket over the page's own origin with
// the session cookie, which makes the coordinator treat the page as a web
// client. It never relays `signing/request` to one, so a test hands the page
// a request with `deliver`, as the app's socket would, and reads what the
// page sent with `sent`.
import type { Page } from "@playwright/test";

interface DesktopStandIn {
  sent: string[];
  /** The arguments of each `gpg_sign` the page invoked. */
  signs: { nonce: string; payload: string }[];
  deliver(text: string): void;
}

/**
 * What the stand-in for the `gpg` signer of ADR 0082 answers. Without
 * `sign`, a signature waits until the page cancels it.
 */
export interface SignerStandIn {
  key: { fingerprint: string | null; userIds: string[] };
  sign?: { signature: string } | { failure: { kind: string; message: string } };
}

const DEFAULT_SIGNER: SignerStandIn = {
  key: { fingerprint: null, userIds: [] },
  sign: {
    signature:
      "-----BEGIN PGP SIGNATURE-----\n\nstand-in\n-----END PGP SIGNATURE-----\n",
  },
};

declare global {
  interface Window {
    __desktop: DesktopStandIn;
  }
}

/** Installs the stand-in before the page's own script runs. */
export async function installDesktop(
  page: Page,
  signer: SignerStandIn = DEFAULT_SIGNER,
): Promise<void> {
  await page.addInitScript((signer) => {
    interface Socket {
      ws: WebSocket;
      channel: number;
      index: number;
    }
    type Callback = (message: unknown) => void;
    const callbacks = new Map<number, Callback>();
    let nextCallback = 1;
    const sockets: Socket[] = [];
    const sent: string[] = [];
    const signs: { nonce: string; payload: string }[] = [];
    const cancels = new Map<string, () => void>();
    const emit = (socket: Socket, message: unknown) =>
      callbacks.get(socket.channel)?.({ index: socket.index++, message });
    const target = window as unknown as Record<string, unknown>;
    target.isTauri = true;
    target.__TAURI_INTERNALS__ = {
      transformCallback(callback: Callback) {
        const id = nextCallback++;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback(id: number) {
        callbacks.delete(id);
      },
      async invoke(command: string, args: Record<string, unknown>) {
        const socket = sockets[Number(args.id) - 1];
        switch (command) {
          case "coordinator_request": {
            const body = args.body as string | null;
            const answer = await fetch(String(args.path), {
              method: String(args.method),
              headers:
                body === null ? {} : { "content-type": "application/json" },
              body: body ?? undefined,
            });
            return {
              status: answer.status,
              retryAfter: answer.headers.get("retry-after"),
              body: await answer.text(),
            };
          }
          case "coordinator_connect": {
            const ws = new WebSocket(
              `${location.origin.replace(/^http/, "ws")}/api/v1/ws`,
            );
            const opened: Socket = {
              ws,
              channel: (args.events as { id: number }).id,
              index: 0,
            };
            sockets.push(opened);
            ws.onopen = () => emit(opened, { kind: "open" });
            ws.onmessage = (event) =>
              emit(opened, { kind: "message", text: String(event.data) });
            ws.onclose = (event) =>
              emit(opened, {
                kind: "close",
                code: event.code,
                reason: event.reason,
              });
            return sockets.length;
          }
          case "coordinator_send":
            sent.push(String(args.text));
            socket?.ws.send(String(args.text));
            return null;
          case "coordinator_close":
            socket?.ws.close(Number(args.code), String(args.reason));
            return null;
          case "notify":
            return null;
          case "gpg_key":
            return signer.key;
          case "gpg_sign": {
            const nonce = String(args.nonce);
            signs.push({ nonce, payload: String(args.payload) });
            const answer = signer.sign;
            // Tauri rejects a command with the error value the app
            // serialized, which is a plain object and not an Error.
            if (answer === undefined)
              return new Promise((_resolve, reject) =>
                cancels.set(nonce, () =>
                  // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
                  reject({
                    kind: "canceled",
                    message: "the signature was stopped in the app",
                  }),
                ),
              );
            // eslint-disable-next-line @typescript-eslint/only-throw-error
            if ("failure" in answer) throw answer.failure;
            return answer.signature;
          }
          case "gpg_cancel":
            cancels.get(String(args.nonce))?.();
            cancels.delete(String(args.nonce));
            return null;
          default:
            throw new Error(`the stand-in has no command ${command}`);
        }
      },
    };
    window.__desktop = {
      sent,
      signs,
      deliver(text) {
        const socket = sockets[sockets.length - 1];
        if (socket !== undefined) emit(socket, { kind: "message", text });
      },
    };
  }, signer);
}

/** Hands the page an envelope as if the coordinator had relayed it. */
export async function deliver(page: Page, envelope: unknown): Promise<void> {
  await page.evaluate(
    (text) => window.__desktop.deliver(text),
    JSON.stringify(envelope),
  );
}

/** The envelopes the page sent, parsed. */
export async function sent(
  page: Page,
): Promise<
  { routing: Record<string, unknown>; payload: Record<string, unknown> }[]
> {
  const texts = await page.evaluate(() => window.__desktop.sent);
  return texts.map((text) => JSON.parse(text) as never);
}

/** The arguments of each `gpg_sign` the page invoked. */
export async function signs(
  page: Page,
): Promise<{ nonce: string; payload: string }[]> {
  return page.evaluate(() => window.__desktop.signs);
}
