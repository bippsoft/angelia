# 0003. Reimplementing behavior from specifications

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia matches behavior that users expect from existing tools. We implement that behavior ourselves and do not copy code from other projects.

## Decision

1. Where we study another project, a review step writes a specification in prose describing behavior, data shapes and protocols. The specification contains no code, no identifiers copied verbatim and no copied comments.
2. Implementation works from the specification and this repository, not from the other project's source.
3. Code we do take from another project, as a dependency or a vendored copy, keeps its license and notices. `cargo-deny` and the JavaScript license check enforce the allowed licenses under [ADR 0002](0002-license-split.md).

A specification step may run a pinned vendor binary as a black box against local stand-ins for the vendor service, under a sandbox that blocks other network access, with no account and dummy credentials.

Specifications are working material and are not committed.

## Consequences

Committed code is our own expression of the behavior it implements. Review looks for verbatim copying, and copied code that is found is removed or brought under rule 3. The rule covers expression and does not make code that resembles another project exempt from that project's license.
