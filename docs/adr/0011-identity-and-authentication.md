# 0011. Identity and authentication

- Status: Accepted
- Date: 2026-12-19

## Context

OIDC is a product requirement for both single-tenant and multi-tenant deployments. The first slice in [ADR 0007](0007-milestones-and-first-slice.md) serves one owner on their own hosts, and building a full OIDC integration before any session works would delay the slice without testing anything the slice needs. The data model still has to admit OIDC later, since a migration that rewrites every user reference is expensive once audit records exist.

## Decision

The first slice ships one local owner account. On first start the coordinator prints a bootstrap token to its log, and the owner uses it once to set a passkey or a password. The token is then invalidated.

Users are keyed by the pair `(issuer, subject)` from the first migration. The local owner account uses a reserved local issuer, so an OIDC user and a local user are rows of the same shape.

M2 adds OIDC. Web and desktop clients use the authorization code flow with PKCE. The CLI and daemon enrollment use the device authorization flow. Single-tenant mode trusts one issuer. Multi-tenant mode, in M5, maps a tenant either from an issuer per tenant or from a configured claim.

M2 also adds role-based access control with four roles: owner, maintainer, reviewer and viewer. Signing is a separate permission, so a user can review without being able to land. The coordinator maps each signing public key to an identity, and a landing is refused when the key that signed it does not belong to the user who approved it.

Secrets for the identity layer, such as `oidc.clientSecretFile`, follow [ADR 0012](0012-secrets-through-nix.md).

## Consequences

OIDC arrives in M2 without a schema migration on the user table. The bootstrap token is the one secret that appears in a log, so it is single use and expires after first login. Until M2 every authenticated request belongs to the owner, and the authorization checks written in M1 still name the permission they require, so M2 fills in the role lookup and does not have to find every call site.
