// The TypeScript form of the protocol types in the `angelia-protocol` crate,
// per ADR 0004, ADR 0008 and ADR 0037. The modules under `generated/` come
// from `just codegen`, and the `protocol-codegen` flake check fails when they
// differ from a fresh generation.
export type * from "./generated/types.ts";
export * from "./generated/methods.ts";
