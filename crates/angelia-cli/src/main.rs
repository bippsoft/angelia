//! The `angelia` command-line client.

fn main() {}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia");
    }
}
