//! Wire protocol types shared by `angelia-daemon`, `angelia-coordinator` and the clients.
//!
//! The types arrive with protocol v1 under ADR 0008. Until then the crate is empty.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_PKG_NAME"), "angelia-protocol");
    }
}
