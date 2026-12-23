//! The `angelia-daemon` program, which runs on each development host and hosts agent sessions.

fn main() {}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-daemon");
    }
}
