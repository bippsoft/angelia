// The client side of the coordinator's API under ADR 0043, ADR 0046 and
// ADR 0050. The HTTP calls log in and out with a password or a passkey, and
// `ProtocolClient` speaks JSON-RPC over the WebSocket. `mergeTasks` keeps
// the newest copy of each task under ADR 0054. The web app and, later, the
// desktop app share all of it, with the task creation flow of ADR 0068,
// the environment records of ADR 0073, the agent threads of ADR 0077, the
// signing review of ADR 0079, the approval and ask answers of ADR 0086
// the composer of ADR 0087 and its controls under ADR 0060, the Daemons
// section of ADR 0093, and the repository registration of ADR 0094.
export * from "./approval.ts";
export * from "./backoff.ts";
export * from "./client.ts";
export * from "./composer.ts";
export * from "./daemons.ts";
export * from "./environment.ts";
export * from "./errors.ts";
export * from "./harness.ts";
export * from "./http.ts";
export * from "./landing.ts";
export * from "./new-task.ts";
export * from "./passkey.ts";
export * from "./plan.ts";
export * from "./repository.ts";
export * from "./review.ts";
export * from "./signing.ts";
export * from "./tasks.ts";
export * from "./thread.ts";
