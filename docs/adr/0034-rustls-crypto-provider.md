# 0034. rustls crypto provider

- Status: Accepted
- Date: 2026-12-23

## Context

[ADR 0013](0013-transport-security-and-end-to-end-encryption.md) has the coordinator accept TLS itself, and [ADR 0033](0033-coordinator-configuration.md) sends traces over OTLP/HTTP through `reqwest`. Both run on rustls, which hands every cryptographic operation to a `CryptoProvider`. rustls 0.23 builds in two providers, `aws-lc-rs` and `ring`. Its documentation also lists providers backed by BoringSSL, graviola, Mbed TLS, OpenSSL, RustCrypto, SymCrypt and wolfCrypt, and marks the BoringSSL, RustCrypto and wolfCrypt ones as experimental or work in progress. The rest bind a C library that the Nix build would have to supply on every platform, so this record compares the two built-in providers.

ADR 0033 accepted only `http` endpoints because turning on TLS in `reqwest` failed the license check of [ADR 0002](0002-license-split.md). With the `reqwest-rustls` feature of `opentelemetry-otlp` enabled, `cargo deny check licenses` rejects `webpki-root-certs` 1.0.12 under `CDLA-Permissive-2.0`, and nothing else. That crate is Mozilla's root certificate list, not a crypto provider. `rustls-platform-verifier` 0.7.1, which `reqwest` 0.13 uses to check certificates against the operating system trust store, depends on it only when built for `wasm32`. `cargo tree --target all -i webpki-root-certs` reaches it, and the same command for the host target finds nothing.

The two providers compare as follows.

- **License.** `aws-lc-rs` 1.20.0 is `ISC AND (Apache-2.0 OR ISC)`. `aws-lc-sys` 0.48.0 is `ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause` with two further choices that each include `Apache-2.0`. `ring` 0.17.14 is `Apache-2.0 AND ISC`. All three pass the allow list of ADR 0002 unchanged.
- **Build.** Both compile C and assembly through the `cc` crate, so the Nix sandbox needs only the C compiler that stdenv already provides. `aws-lc-sys` ships pregenerated bindings and needs no CMake, Go or bindgen outside its FIPS build. It compiles all of AWS-LC, which is a larger C build than the subset `ring` carries, so a clean build of the dependency layer takes longer.
- **Maintenance.** AWS maintains `aws-lc-rs` and released 1.20.0 on 2026-12-12. The last `ring` release is 0.17.14 from 2025-03-11.
- **Defaults.** rustls 0.23 turns on `aws-lc-rs` by default, and the `rustls` feature of `reqwest` 0.13 selects it. Choosing `ring` would need `rustls-no-provider` on `reqwest` and a guard against any later dependency turning `aws-lc-rs` back on.
- **Algorithms.** The default key exchange groups of `aws-lc-rs` start with the hybrid post-quantum `X25519MLKEM768`. `ring` offers X25519, P-256 and P-384 only. `aws-lc-rs` also has a FIPS build behind its `fips` feature, which needs CMake and Go.

## Decision

Every Angelia program that uses rustls uses the `aws-lc-rs` provider.

The `angelia-tls` crate holds `install_crypto_provider`, which installs `aws-lc-rs` as the process default and leaves an installed provider in place on a later call. The crate is under Apache-2.0, so the daemon and the CLI can depend on it under ADR 0002. Each program calls it at the top of `main`, before anything builds a rustls configuration. The workspace enables rustls with only the `aws_lc_rs`, `std` and `tls12` features, which keeps `ring` out of the graph. `reqwest` 0.13 uses the process default when one is installed, so the OTLP exporter and the coordinator TLS listener share one provider.

`opentelemetry-otlp` is built with `reqwest-rustls`, and `otlp.endpoint` accepts `http` and `https`. The exporter verifies the collector certificate through `rustls-platform-verifier`, which reads the operating system trust store.

`deny.toml` admits `webpki-root-certs` under `CDLA-Permissive-2.0` through a named exception, which ADR 0002 records. rustls and `aws-lc-rs` also bring a second version of `getrandom`, `r-efi` and `windows-link`. The newer `getrandom` builds only on Windows, `r-efi` only on UEFI and the older `windows-link` only on Android, so `deny.toml` skips each with its reason.

The FIPS build stays off.

## Consequences

A program that uses rustls depends on `angelia-tls` and calls `install_crypto_provider` first. The daemon and the CLI add the call when they first open a TLS connection. TLS connections offer post-quantum key exchange. A clean build compiles AWS-LC, which crane caches in the dependency layer, so the cost returns only when `Cargo.lock` changes. An operator can point `otlp.endpoint` at a remote collector over `https`.

On Linux, `reqwest` builds the certificate verifier when it builds the client, and the verifier fails when it finds no CA certificate. The OTLP exporter therefore needs the system CA certificates, or a bundle named by `SSL_CERT_FILE`, for `http` endpoints as well as `https` ones. NixOS provides them. The Nix sandbox does not, so the `rust-nextest` check sets `SSL_CERT_FILE` to the `cacert` bundle. The OCI image of [ADR 0031](0031-coordinator-package-and-oci-image.md) carries the `cacert` bundle and sets `SSL_CERT_FILE` the same way.

A deployment that needs FIPS 140-3 can turn on the `fips` feature later, at the cost of CMake and Go in the build.
