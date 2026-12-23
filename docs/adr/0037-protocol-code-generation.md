# 0037. Protocol code generation

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0008](0008-wire-protocol.md) makes the Rust types in `angelia-protocol` the source of truth, generates the JSON Schema with `schemars`, and names `ts-rs` or `specta` for the TypeScript. [ADR 0004](0004-monorepo-layout.md) gives the regeneration to the `xtask` crate and has CI fail when the committed output differs. Every public protocol type derives `schemars::JsonSchema`, and three schemas are written by hand, which are `ProtocolVersion`, `JsonRpcVersion` and the nullable id of a response.

The TypeScript has to agree with that schema where clients depend on it. Enums tagged by `type`, such as `ItemContent` and `ApprovalScope`, must come out as unions that a `switch` on `type` narrows. `ItemContent::Unsupported` is a decoding fallback that the schema leaves out and that no sender may write. Members that hold any JSON value, such as `ToolCall.input`, must accept `null`.

Three ways of producing the TypeScript were weighed.

- **A derive crate.** `ts-rs` 12 and `specta` derive TypeScript from the Rust types, and both are MIT licensed, which ADR 0002 allows. Either needs a second derive on every protocol type and attributes such as `#[ts(skip)]` beside the `schemars` ones. Each reads the serde attributes on its own, and the `ts-rs` README does not list `#[serde(other)]` or `#[serde(transparent)]` as supported, while the protocol uses both. The hand-written schemas would need hand-written TypeScript as well.
- **A JSON Schema tool run through pnpm.** `json-schema-to-typescript` 16.0.0 is MIT licensed. Run on the generated schema with `unreachableDefinitions` and `additionalProperties: false`, it dropped the `$ref` beside the tag of every newtype variant. The `tool_call` item became `interface ToolCall { type: "tool_call" }` with none of the members of a tool call, and numbered copies such as `Diff1` and `Request1` appeared. It rendered the any-value schema `true` as `{ [k: string]: unknown }`, which rejects `null` and strings. The drift check would also need Node and the pnpm store beside the Rust build.
- **A renderer in `xtask`.** The protocol schema uses a small set of keywords, and a renderer for that set is a few hundred lines of Rust with no new dependency.

## Decision

`xtask codegen` renders the TypeScript from the JSON Schema. The schema is the one description of the protocol that leaves Rust, so the TypeScript cannot disagree with it.

- **Schema.** One `schemars` generator with the draft 2020-12 settings collects a definition for every public type of `angelia-protocol`. `packages/protocol/schema/protocol.schema.json` holds them under `$defs`, and its root refers to `Envelope`, so the file validates one WebSocket text frame. A test scans the protocol sources and fails when a public type has no definition.
- **Method table.** `packages/protocol/schema/methods.json` lists the methods of `method.rs` in order, each with its frame, its direction, its params and its result. Each binding in `method.rs` declares its direction as the `DIRECTION` constant of `RequestMethod` or `NotificationMethod`, and a test there checks every binding against the table in the module documentation. A test in `xtask` compares the list with the `method!` invocations in `method.rs`.
- **TypeScript.** `packages/protocol/src/generated/types.ts` declares one type per definition. `packages/protocol/src/generated/methods.ts` maps each method name to its direction, params and result, and exports the method names by frame and by direction as constants. `@angelia/protocol` re-exports both from `src/index.ts`.
- **Rendering.** An object becomes an interface with its descriptions as JSDoc, and a member outside `required` is optional. An enum tagged by `type` becomes a union whose members carry the tag literal, and a newtype variant becomes the tag intersected with the type it wraps. The any-value schema becomes `unknown`. A keyword outside the supported set stops the generation with an error, so a new construct gets a rule on purpose and never degrades to `unknown`.
- **Contract.** The schema uses the deserialize contract of `schemars`, so it describes what a receiver accepts. A member with a serde default is optional, and an `Option` member also accepts `null`. A sender that keeps to the schema is always accepted.
- **Unsupported item kinds.** The schema and the TypeScript describe what a v1 sender writes, so `ItemContent` is a closed union without `unsupported`. A client that reads items keeps a default branch for an unknown `type` and renders the placeholder card that ADR 0008 describes.
- **Headers.** Every generated file opens with a sentence naming `just codegen` and `cargo run -p xtask -- codegen` and asking the reader not to edit it. JSON carries it as `$comment` and TypeScript as a line comment. treefmt skips `packages/protocol/src/generated/`, so the files stay exactly what `xtask` writes.
- **Drift.** The `protocol-codegen` flake check runs `xtask codegen --check`, which writes nothing, names each file that differs from a fresh generation, and tells the reader to run `just codegen`.

## Consequences

The TypeScript and the JSON Schema cannot drift apart, and the drift check needs only the Rust toolchain. The protocol types carry no second derive. The renderer is code this repository maintains, and a new construct such as `pattern` or a tuple needs a rule in `crates/xtask/src/typescript.rs` before the generation passes. TypeScript cannot express a closed object, so `deny_unknown_fields` on the JSON-RPC frames shows only in the schema. Integers come out as `number`, which is exact only up to 2^53. `Payload` keeps the any-value schema it has in `angelia-protocol`, so `Envelope.payload` is `unknown` in TypeScript until that schema is narrowed to `Message`. ADR 0008 is amended to name this renderer in place of `ts-rs` or `specta`.
