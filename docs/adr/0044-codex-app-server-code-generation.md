# 0044. Codex App Server code generation

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0016](0016-codex-integration.md) has the daemon drive Codex through the App Server and generate Rust types from the schema of the pinned binary, with the output committed and a drift check in CI. [ADR 0032](0032-agent-binaries-from-llm-agents-nix.md) pins `codex` 0.179.0 through the `llm-agents` input, and `nix/agents.nix` exposes it as `daemon-tools.tools.codex`.

`codex app-server generate-json-schema --out DIR` writes 333 files of 5.1 MB. Each type has a file under `v1/` or `v2/`, and two bundles join them. `codex_app_server_protocol.v2.schemas.json` leaves out the JSON-RPC frames, `ServerRequest` and the approval params. `codex_app_server_protocol.schemas.json` holds every definition. It is draft-07 JSON of 850,062 bytes, with 85 definitions at the top level and 740 nested under `definitions.v2`. Two names appear at both levels with the same schema, so the bundle defines 822 types. Two runs wrote identical files, and the `aarch64-darwin` and `aarch64-linux` builds wrote the same bundle byte for byte. The command needs no account and no network, and it ran with network access denied under `sandbox-exec` on darwin and in the Linux build sandbox.

With `--experimental` the bundle grows to 1,068,387 bytes and 1,014 types, and the client request methods grow from 110 to 196. The public App Server documentation says the server refuses experimental methods and fields unless `initialize` sets `experimentalApi`.

The schema is `schemars` output from serde types. It uses `type`, `properties`, `required`, `additionalProperties`, `items`, `enum`, `const`, `$ref`, `allOf`, `anyOf` and `oneOf`, and the annotations `description`, `title`, `default`, `format`, `minimum` and `minLength`. Enums appear in three serde forms. Most are tagged by a member such as `type` or `method`. Approval decisions are externally tagged, and a few, such as `RequestId`, are untagged. An `anyOf` with a `null` member marks an optional value.

Three ways of producing the Rust were weighed.

- **`typify`.** `typify-impl` 0.11.0 is Apache-2.0 licensed and depends on `schemars` 0.8.22, while the workspace uses `schemars` 1.2.3. `deny.toml` denies a second version of a crate, so it would need new `skip` entries. Its output carries the JSON Schema of each type in that type's documentation, and printing it needs a formatter as well.
- **The `codex-app-server-protocol` crate.** ADR 0016 rules it out, since a fork published it.
- **A renderer in `xtask`.** [ADR 0037](0037-protocol-code-generation.md) renders TypeScript from a JSON Schema in `xtask` with no new dependency. The Codex schema uses a similarly small set of keywords.

## Decision

`xtask codex-codegen` renders the Rust from the schema bundle that a Nix build of the pinned `codex` writes.

- **Schema package.** `packages.codex-app-server-schema` in `nix/agents.nix` runs `codex app-server generate-json-schema` from `daemon-tools.tools.codex` in a `runCommand`, with `HOME` and `CODEX_HOME` set to empty directories. It keeps `codex_app_server_protocol.schemas.json`, writes the package version to `codex-version`, and copies `NOTICE` and `LICENSE` from the root of the source the package was built from. Its output references no store path, and its only build inputs beyond the standard environment are `codex` and its source. `angelia-daemon-tools` is not in its closure or in that of the check, so the Cachix filter of ADR 0032 has nothing to exclude.
- **Stable surface.** The generation runs without `--experimental`. The daemon never sets `experimentalApi`, so types for experimental methods and fields would describe calls the server refuses. They would also make a Codex bump show changes to a surface Angelia does not use.
- **Committed schema.** `crates/angelia-codex-protocol/schema/` holds the bundle, `NOTICE` and `LICENSE` byte for byte, and `codex-version`. The per-type files and the v2 bundle stay out, since the bundle holds every definition they hold.
- **Namespace.** `xtask` joins the top-level definitions and those under `definitions.v2` into one namespace and points each `$ref` at it. A name defined twice with different schemas stops the generation.
- **Rendering.** `crates/xtask/src/rust.rs` maps each construct back to a serde representation. An object becomes a struct, and a member outside `required` becomes an `Option` that is left out when it is `None`. A struct whose members are all optional derives `Default`. A string `enum` becomes an enum of unit variants. A `oneOf` or `anyOf` whose members share one required single-value string member becomes an enum tagged by it, and members beside the alternatives become a struct with the enum flattened into it, as in `ServerNotification` and `ThreadItem`. String enums mixed with single-member objects become an externally tagged enum, and a trailing member that allows several types becomes an untagged `Unknown` variant. Other alternatives become untagged enums, and a type reached again without a collection between is boxed. Variant names come from the JSON names, and when two collide, such as `openai/form` and `openaiForm`, the separators are spelled out. A keyword outside the supported set stops the generation with an error.
- **Reading.** Members the schema does not list are ignored, and `additionalProperties: false` has no effect. Annotations and constraints such as `minLength` carry no type. Integer formats map onto the Rust integer of the same width, and `uint` becomes `u64`.
- **Crate.** `angelia-codex-protocol` is Apache-2.0 and depends on `serde` and `serde_json` only. `src/generated.rs` holds the types and `CODEX_VERSION`, and its header names `just codegen` and asks the reader not to edit it. `src/lib.rs` re-exports it and allows `clippy::large_enum_variant` on it, since enum sizes follow the protocol. rustfmt and treefmt skip the file, so it stays exactly what `xtask` writes. Doctests are off, since the copied descriptions hold examples that are not Rust.
- **License.** The schema and the descriptions in `generated.rs` are Codex's own text, which OpenAI publishes under Apache-2.0, so the repository holds a derivative of that work. Section 4(d) of the license requires its `NOTICE` to travel with it, and rule 3 of [ADR 0003](0003-clean-room-specifications.md) keeps the license and notices of a vendored copy. `schema/NOTICE` and `schema/LICENSE` are the files at the root of the pinned Codex source, and the header of `generated.rs` and the crate documentation name them. The renderer in `crates/xtask/src/rust.rs` and the rest of the crate are this repository's own code under Apache-2.0.
- **Drift.** The `codex-protocol-codegen` flake check runs `xtask codex-codegen --check` against the schema package. It covers the bundle, `codex-version`, `NOTICE`, `LICENSE` and `generated.rs`. It writes nothing, names each committed file that differs from a fresh generation, and tells the reader to run `just codegen`. `just codegen` runs the protocol generation of ADR 0037 and then this one, and `just crates::codex-codegen` runs this one alone.

## Consequences

A lock change that moves `codex` changes the schema, `codex-version`, `generated.rs` and any change to `NOTICE` or `LICENSE` in the same pull request, and the check fails until `just codegen` has run. The bundle is 31,382 lines and the Rust is 11,792 lines, so a bump diff is read by type name rather than in full. `just codegen` needs Nix, since it builds the schema package.

The schema does not say which type a method returns. For 95 of the 98 client requests with params, the result type is the params type with `Response` in place of `Params`, and the adapter of issue #39 names the result type per method. A notification method or item type outside the pinned schema fails to decode, and the adapter treats that line as unknown.

The renderer is code this repository maintains. A new construct in a later Codex schema needs a rule in `crates/xtask/src/rust.rs` before the generation passes. Using an experimental method later means adding `--experimental` to the schema package and setting `experimentalApi` in the adapter, which is a new decision. ADR 0016 is amended to say that a Nix build runs the binary and `xtask` renders its output.
