# 0006. Platform targets

- Status: Accepted
- Date: 2026-12-19

## Context

Sandboxing, service management and Nix integration differ between Linux and macOS, and the daemon depends on all three. The coordinator is plain Rust with no sandboxing of its own, so building it for another platform is cheap. The brief also says all three programs can run side by side, and a single user on a Mac will want exactly that. Tauri makes the client cheap to build for every desktop platform.

## Decision

The targets are as follows.

- `angelia-daemon` targets Linux first, on NixOS or any distribution with Nix. macOS through nix-darwin follows.
- `angelia-coordinator` builds for Linux and macOS. On macOS it runs as a launchd agent through nix-darwin or Home Manager. Linux and the OCI image are the supported production targets.
- The desktop client builds for macOS, Linux and Windows.
- Windows runs the client only.

## Consequences

The sandbox tiers in milestone 3 target bubblewrap on Linux before seatbelt on macOS. CI builds and tests the daemon and coordinator on Linux and macOS, and the client on all three desktop platforms. A macOS user can run a coordinator, a daemon and the client on one machine, which is documented as a development and single-user setup rather than a production deployment. Signing on Windows depends on the PC/SC path in [ADR 0021](0021-signature-format-and-signers.md), since GnuPG is less common there.
