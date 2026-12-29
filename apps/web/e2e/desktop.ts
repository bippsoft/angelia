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
  deliver(text: string): void;
}

declare global {
  interface Window {
    __desktop: DesktopStandIn;
  }
}

/** Installs the stand-in before the page's own script runs. */
export async function installDesktop(page: Page): Promise<void> {
  await page.addInitScript(() => {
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
          default:
            throw new Error(`the stand-in has no command ${command}`);
        }
      },
    };
    window.__desktop = {
      sent,
      deliver(text) {
        const socket = sockets[sockets.length - 1];
        if (socket !== undefined) emit(socket, { kind: "message", text });
      },
    };
  });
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
