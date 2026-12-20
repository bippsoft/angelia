# 0003. Reimplementing behaviour from specifications

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia matches behaviour that users expect from existing tools. We implement that behaviour ourselves and do not copy code from other projects.

## Decision

1. Where we study another project, a review step writes a specification in prose describing behaviour, data shapes and protocols. The specification contains no code, no identifiers copied verbatim and no copied comments.
2. Implementation works from the specification and this repository, not from the other project's source.
3. Code we do take from another project, as a dependency or a vendored copy, keeps its licence and notices. `cargo-deny` and the JavaScript licence check enforce the allowed licences under [ADR 0002](0002-licence-split.md).

Specifications are working material and are not committed.

## Consequences

Committed code is our own expression of the behaviour it implements. Review looks for verbatim copying, and copied code that is found is removed or brought under rule 3. The rule covers expression and does not make code that resembles another project exempt from that project's licence.
