// A transport the tests drive by hand, standing in for a WebSocket.
import type { Connect, SocketEvents } from "./client.ts";

export interface SentEnvelope {
  version: number;
  routing: Record<string, unknown>;
  payload: Record<string, unknown>;
}

export class FakeSocket {
  readonly url: string;
  readonly events: SocketEvents;
  readonly sent: unknown[] = [];
  closedWith: { code?: number; reason?: string } | undefined;

  constructor(url: string, events: SocketEvents) {
    this.url = url;
    this.events = events;
  }

  /** The envelopes sent so far, parsed. */
  envelopes(): SentEnvelope[] {
    return this.sent.map((text) => JSON.parse(text as string) as SentEnvelope);
  }

  /** The payload of the last envelope sent. */
  last(): Record<string, unknown> {
    const all = this.envelopes();
    const last = all[all.length - 1];
    if (last === undefined) throw new Error("nothing was sent");
    return last.payload;
  }

  open(): void {
    this.events.open();
  }

  /** Delivers an envelope from the coordinator. */
  receive(
    payload: unknown,
    routing: Record<string, unknown> = { tenant: "default", kind: "" },
    version = 1,
  ): void {
    this.events.message(JSON.stringify({ version, routing, payload }));
  }

  drop(code = 1006, reason = ""): void {
    this.events.close(code, reason);
  }
}

/** A `Connect` that records each socket it opens. */
export function fakeConnect(): { connect: Connect; sockets: FakeSocket[] } {
  const sockets: FakeSocket[] = [];
  const connect: Connect = (url, events) => {
    const socket = new FakeSocket(url, events);
    sockets.push(socket);
    return {
      send: (text) => socket.sent.push(text),
      close: (code, reason) => {
        socket.closedWith = { code, reason };
      },
    };
  };
  return { connect, sockets };
}
