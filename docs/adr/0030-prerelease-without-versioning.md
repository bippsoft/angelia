# 0030. Prerelease without versioning

- Status: Accepted
- Date: 2026-12-19

## Context

A versioning scheme, a changelog and a release pipeline carry ongoing cost. Until the goals in `docs/design.md` are met, Angelia has no users who depend on a stable release, and the protocol and module options will change often.

## Decision

Angelia is in prerelease. We do not cut versions, publish tagged releases or maintain a changelog until the goals of the milestones in [ADR 0007](0007-milestones-and-first-slice.md) are met. Cargo and package manifests carry a placeholder `0.0.0` version.

The protocol still carries its own version field from the start, as [ADR 0008](0008-wire-protocol.md) requires, because the daemon and coordinator must detect mismatched peers even before any release exists.

How releases are numbered, signed and built is decided in a later ADR when the prerelease ends.

## Consequences

Users of the prerelease track `main` through the flake. Nothing guarantees compatibility between two commits, apart from the protocol version check. Release engineering does not compete with feature work during the build-out.
