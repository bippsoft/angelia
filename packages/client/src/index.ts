// The client side of the coordinator's API under ADR 0043, ADR 0046 and
// ADR 0050. The HTTP calls log in and out with a password or a passkey, and
// `ProtocolClient` speaks JSON-RPC over the WebSocket. The web app and,
// later, the desktop app share both.
export * from "./backoff.ts";
export * from "./client.ts";
export * from "./errors.ts";
export * from "./http.ts";
export * from "./passkey.ts";
