//! The `angelia-coordinator` program, which joins daemons into one system and holds tasks, tenancy and audit.

fn main() {}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-coordinator");
    }
}
