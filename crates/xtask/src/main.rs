//! Repository tasks run with `cargo run -p xtask`.
//!
//! - `codegen` writes the JSON Schema, the method table and the TypeScript
//!   types of `angelia-protocol` into `packages/protocol`, as ADR 0004 and
//!   ADR 0037 describe.
//! - `codex-codegen --schema DIR` copies the Codex App Server schema that the
//!   `codex-app-server-schema` package wrote to `DIR` into
//!   `crates/angelia-codex-protocol` and renders Rust types from it, as ADR
//!   0044 describes.
//!
//! `just codegen` runs both. With `--check` either command writes nothing
//! and fails when a committed file differs from a fresh generation. The
//! `protocol-codegen` and `codex-protocol-codegen` flake checks run them so.

mod codegen;
mod codex;
mod rust;
mod typescript;

use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo run -p xtask -- codegen [--check]
       cargo run -p xtask -- codex-codegen --schema DIR [--check]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["codegen"] => codegen::run(codegen::Mode::Write),
        ["codegen", "--check"] => codegen::run(codegen::Mode::Check),
        ["codex-codegen", "--schema", dir] => codex::run(Path::new(dir), codegen::Mode::Write),
        ["codex-codegen", "--schema", dir, "--check"] => {
            codex::run(Path::new(dir), codegen::Mode::Check)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_name_is_xtask() {
        assert_eq!(env!("CARGO_BIN_NAME"), "xtask");
    }
}
