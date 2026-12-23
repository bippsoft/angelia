// Wire values from the tests in `crates/angelia-protocol`, checked against the
// generated types by `tsc`. Nothing imports this module. It fails the
// typecheck when the generated types stop accepting what the Rust side
// writes, or start accepting what it rejects.
import type {
  Direction,
  Envelope,
  Item,
  ItemContent,
  Message,
  RequestMethods,
  Thread,
} from "./index.ts";

export const envelope = {
  version: 1,
  routing: {
    tenant: "acme",
    daemon: "devbox-1",
    thread: "th-01",
    kind: "turn/start",
  },
  traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
  payload: {
    jsonrpc: "2.0",
    id: 7,
    method: "turn/start",
    params: { text: "fix the build" },
  },
} satisfies Envelope;

export const frames = [
  { jsonrpc: "2.0", id: "r1", method: "thread/read" },
  {
    jsonrpc: "2.0",
    method: "item/delta",
    params: { turn: "tu-1", item: "it-1", text: "lo" },
  },
  { jsonrpc: "2.0", id: "r1", result: null },
  { jsonrpc: "2.0", id: null, error: { code: -32602, message: "bad params" } },
] satisfies Message[];

export const contents = [
  { type: "agent_message", text: "Done." },
  {
    type: "tool_call",
    name: "Bash",
    kind: "execute",
    title: "cargo test",
    input: null,
  },
  {
    type: "diff",
    changes: [
      { path: "README.md", change: "add", diff: "@@ -0,0 +1 @@\n+hi\n" },
    ],
  },
  {
    type: "approval",
    prompt: {
      call: "it-0",
      tool: "Bash",
      title: "cargo test",
      options: [],
      scopes: [{ type: "once" }],
    },
    decision: {
      option: "allow",
      scope: {
        type: "task",
        target: {
          type: "call",
          tool: "Bash",
          input: { command: "cargo test" },
        },
      },
      rule: "rule-9",
    },
  },
] satisfies ItemContent[];

export const thread = {
  id: "th-01",
  turns: [{ id: "tu-1", status: "completed" }],
} satisfies Thread;

export const interrupted =
  null satisfies RequestMethods["turn/interrupt"]["result"];

// @ts-expect-error The fallback item kind is never sent.
export const unsupported: ItemContent = { type: "unsupported" };

// @ts-expect-error A tool call needs its members beside the tag.
export const bareToolCall: ItemContent = { type: "tool_call" };

export const declined: Item = {
  id: "it-1",
  // @ts-expect-error Item status is a closed set.
  status: "declined",
  content: { type: "thinking", text: "" },
};

export const approvalSender: Direction =
  "daemon_to_client" satisfies RequestMethods["approval/request"]["direction"];

// @ts-expect-error A client sends `turn/start`.
export const turnStartSender: RequestMethods["turn/start"]["direction"] =
  "daemon_to_client";
