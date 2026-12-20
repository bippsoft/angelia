# 0013. Transport security and end-to-end encryption

- Status: Accepted
- Date: 2026-12-19

## Context

Code, diffs and agent transcripts travel from the daemon through the coordinator to clients. In a self-hosted single-tenant deployment the coordinator operator is the user. In a hosted multi-tenant deployment the operator is someone else, and the coordinator should not be able to read a tenant's code.

A reverse proxy in front of the coordinator terminates TLS, so it sees every payload in plaintext before forwarding it. A proxy therefore secures the transport but cannot provide end-to-end encryption, since whoever runs it can read the traffic.

## Decision

Responsibility is split in two layers.

The reverse proxy is optional and owns transport concerns: TLS termination with certificates from ACME, client certificate checks once daemons use mTLS, load balancing across coordinator replicas as described in [ADR 0009](0009-load-balancing-readiness.md), and rate limiting at the edge. The coordinator also accepts TLS itself, so a single-host deployment needs no proxy.

Payload encryption between client and daemon belongs to Angelia. The keys live on the client and the daemon, and the coordinator relays ciphertext it cannot open. This ships with multi-tenancy in M5 and is not part of the first slice.

To keep M5 from changing the protocol, the v1 envelope defined in [ADR 0008](0008-wire-protocol.md) already separates routing metadata from payload. Routing fields name the tenant, daemon, thread and message kind. The payload is an opaque body that M5 wraps in encryption.

The daemon authenticates with a token minted at enrollment until mTLS arrives.

## Consequences

The coordinator can route, audit and enforce permissions using only envelope metadata, which it must do once payloads are encrypted. Features that read payload content on the coordinator, such as server-side search over transcripts, conflict with M5 and need to run on a client or daemon instead. Before M5, a coordinator operator can read all traffic, and the documentation states this.
