# 0021. Signature format and signers

- Status: Accepted
- Date: 2026-12-19

## Context

A landing in Angelia is a commit signed by a human with a key that never leaves their device. Git and GitHub accept both OpenPGP and SSH signatures. A YubiKey can hold an OpenPGP key in its OpenPGP applet, or an SSH key through FIDO2. The maintainer already signs with an OpenPGP key on a YubiKey.

Two signer paths exist on the desktop. The client can call the local `gpg`, which works with an existing GnuPG setup on day one. Or it can talk to the card directly over PC/SC through `openpgp-card` 0.7.3 and `card-backend-pcsc` 0.5.2, which `pcsc` supports on Linux, macOS and Windows. The direct path conflicts with a running `scdaemon`, since `scdaemon` takes exclusive access to the card unless `pcsc-shared` is set, and GnuPG documents that option as dangerous.

On mobile, the card is reached over NFC or USB-C, as [ADR 0024](0024-mobile-stack.md) describes. `openpgp-card` accepts a custom backend through its `CardBackend` and `CardTransaction` traits, so the same Rust code can sign whether the bytes travel over PC/SC, NFC or USB.

## Decision

The first slice signs with OpenPGP only. The desktop client signs through the local `gpg` first. A PC/SC signer built on `openpgp-card` and `openpgp-card-rpgp` follows, and when it finds the card held it offers to run `gpgconf --kill scdaemon`. The mobile client reuses that PC/SC signer code with an NFC backend, as described in [ADR 0024](0024-mobile-stack.md).

Whichever signer is used, the client parses the raw commit payload itself, renders what it parsed, and hands exactly those bytes to the signer. It never signs a rendering supplied by the coordinator.

SSH signing is tracked as a separate issue in M6.

## Consequences

The first slice depends on GnuPG being installed on the desktop, which suits the maintainer and most OpenPGP users. Windows users without GnuPG wait for the PC/SC signer. The PC/SC signer is not wasted work, because the mobile signer shares it. Users who sign with SSH keys cannot land until M6.
