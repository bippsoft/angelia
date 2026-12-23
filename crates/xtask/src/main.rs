//! Repository tasks run with `cargo run -p xtask`.
//!
//! - `codegen` writes the JSON Schema, the method table and the TypeScript
//!   types of `angelia-protocol` into `packages/protocol`, as ADR 0004 and
//!   ADR 0037 describe. `just codegen` runs it.
//! - `codegen --check` writes nothing and fails when a committed file
//!   differs from a fresh generation. The `protocol-codegen` flake check
//!   runs it.

mod codegen;
mod typescript;

use std::process::ExitCode;

const USAGE: &str = "usage: cargo run -p xtask -- codegen [--check]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["codegen"] => codegen::Mode::Write,
        ["codegen", "--check"] => codegen::Mode::Check,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match codegen::run(mode) {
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
