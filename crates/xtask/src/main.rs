//! Repository tasks run with `cargo run -p xtask`.
//!
//! ADR 0004 gives this crate the regeneration of the JSON Schema and TypeScript types from
//! `angelia-protocol`. The tasks arrive with protocol v1.

fn main() {}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_name_is_xtask() {
        assert_eq!(env!("CARGO_BIN_NAME"), "xtask");
    }
}
