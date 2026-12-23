//! The tenant of a single-tenant deployment, which ADR 0008 requires.
//!
//! Every envelope names its tenant in `routing.tenant`. Until M5 adds tenants,
//! the coordinator serves one, and this module is the one place its id is
//! defined. Clients do not hard-code it, since the login endpoints and
//! `account/session` return it.

use angelia_protocol::TenantId;

/// The id of the one tenant a single-tenant coordinator serves.
pub const SINGLE_TENANT: &str = "default";

/// [`SINGLE_TENANT`] as a [`TenantId`].
pub fn single_tenant() -> TenantId {
    TenantId::from(SINGLE_TENANT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0008 records this value, so a change amends that record.
    #[test]
    fn the_single_tenant_id_is_stable() {
        assert_eq!(SINGLE_TENANT, "default");
        assert_eq!(single_tenant().as_str(), SINGLE_TENANT);
    }
}
