// Where the page reaches its coordinator. In a browser it is the origin that
// served the page, with the session cookie. The desktop app of ADR 0053 loads
// this same build from its own origin, so its requests and its WebSocket go
// through the app's commands, which hold the session token.
import {
  browserConnect,
  type Connect,
  CoordinatorApi,
  type ProtocolClient,
} from "@angelia/client";
import type { TurnStatus } from "@angelia/protocol";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";

export interface Platform {
  api: CoordinatorApi;
  websocketUrl: string;
  /**
   * The coordinator's address as a daemon dials it, when the page knows it.
   * The desktop app keeps it on the Rust side under ADR 0053.
   */
  coordinatorUrl?: string;
  connect: Connect;
  /** Whether WebAuthn can run here, which ADR 0053 rules out on desktop. */
  passkeys: boolean;
  /**
   * Whether the page reviews `signing/request`, which ADR 0072 relays to
   * native clients alone. The web client can review a change but has no
   * signing screen and no signing action.
   */
  signing: boolean;
  /** Signs through the local `gpg` under ADR 0082, in the desktop app. */
  signer?: Signer;
  /** Shows a native notification, where the platform has them. */
  notify?: (title: string, body: string) => void;
}

/** The key the app signs with, from `signing_key` in its `client.json`. */
export interface SigningKey {
  /** The fingerprint, or null for GnuPG's default key. */
  fingerprint: string | null;
  /** The user IDs of that key that are not revoked, expired or invalid. */
  userIds: string[];
}

/**
 * Why no signature came. `unavailable` and `canceled` leave the request
 * open, while `timeout` and `refused` end it with an error to the daemon.
 */
export interface SignFailure {
  kind: "unavailable" | "canceled" | "timeout" | "refused";
  message: string;
}

export interface Signer {
  key(): Promise<SigningKey>;
  /** Signs exactly `payload`, or rejects with a `SignFailure`. */
  sign(nonce: string, payload: string): Promise<string>;
  /** Stops the `gpg` that signs for `nonce`. */
  cancel(nonce: string): void;
}

/** The answer of the `coordinator_request` command. */
interface Answer {
  status: number;
  retryAfter: string | null;
  body: string;
}

type SocketEvent =
  | { kind: "open" }
  | { kind: "message"; text: string }
  | { kind: "close"; code: number; reason: string };

/** `CoordinatorApi` passes a path such as `/api/v1/status`. */
const desktopFetch: typeof fetch = async (input, init) => {
  if (typeof input !== "string")
    throw new TypeError("the desktop transport takes an API path");
  const answer = await invoke<Answer>("coordinator_request", {
    method: init?.method ?? "GET",
    path: input,
    body: typeof init?.body === "string" ? init.body : null,
  });
  const headers = new Headers({ "content-type": "application/json" });
  if (answer.retryAfter !== null) headers.set("retry-after", answer.retryAfter);
  return new Response(answer.status === 204 ? null : answer.body, {
    status: answer.status,
    headers,
  });
};

/** The app connects to the coordinator it is configured with, not to `url`. */
const desktopConnect: Connect = (_url, events) => {
  const channel = new Channel<SocketEvent>((event) => {
    if (event.kind === "open") events.open();
    else if (event.kind === "message") events.message(event.text);
    else events.close(event.code, event.reason);
  });
  const id = invoke<number>("coordinator_connect", { events: channel });
  id.catch((error: unknown) => events.close(1006, String(error)));
  // Commands wait for the socket id and keep their order.
  let last: Promise<unknown> = id;
  const after = (command: string, args: Record<string, unknown>) => {
    last = last
      .then(() => id)
      .then((socket) => invoke(command, { id: socket, ...args }))
      .catch(() => undefined);
  };
  return {
    send: (text) => after("coordinator_send", { text }),
    close: (code, reason) =>
      after("coordinator_close", { code: code ?? 1000, reason: reason ?? "" }),
  };
};

function browser(): Platform {
  const api = new CoordinatorApi();
  return {
    api,
    websocketUrl: api.websocketUrl(window.location),
    coordinatorUrl: window.location.origin,
    connect: browserConnect,
    passkeys: true,
    signing: false,
  };
}

function desktop(): Platform {
  return {
    api: new CoordinatorApi("", desktopFetch),
    websocketUrl: "angelia-desktop:coordinator",
    connect: desktopConnect,
    passkeys: false,
    signing: true,
    signer: {
      key: () => invoke<SigningKey>("gpg_key"),
      sign: (nonce, payload) => invoke<string>("gpg_sign", { nonce, payload }),
      cancel: (nonce) => {
        invoke("gpg_cancel", { nonce }).catch((error: unknown) =>
          console.warn("the cancel failed:", error),
        );
      },
    },
    notify: (title, body) => {
      invoke("notify", { title, body }).catch((error: unknown) =>
        console.warn("the notification failed:", error),
      );
    },
  };
}

export const platform: Platform = isTauri() ? desktop() : browser();

const TURN_ENDS: Record<TurnStatus, string> = {
  in_progress: "Turn in progress",
  completed: "Turn completed",
  interrupted: "Turn interrupted",
  failed: "Turn failed",
};

/**
 * Raises a notification for each approval request, each signing request and
 * each finished turn while the window is in the background.
 */
export function notifyFrom(client: ProtocolClient): void {
  const notify = platform.notify;
  if (notify === undefined) return;
  const background = () => !document.hasFocus();
  client.observe("approval/request", ({ prompt }) => {
    if (background()) notify("Approval needed", prompt.title);
  });
  client.observe("signing/request", ({ binding }) => {
    if (background()) notify("Signature requested", binding.target);
  });
  client.on("turn/completed", ({ turn }) => {
    if (background()) notify(TURN_ENDS[turn.status], turn.error ?? turn.id);
  });
}
