# 0024. Mobile stack

- Status: Accepted
- Date: 2026-12-19

## Context

The mobile app is a review and signing surface first. It must render the same review and signing screens as the desktop app, and it must sign with a YubiKey over NFC. Three stacks were considered: Tauri 2 mobile, React Native, and native Swift and Kotlin apps reaching a Rust core through `uniffi`.

The official Tauri 2 NFC plugin offers only `isAvailable`, `scan` and `write`, which read and write NDEF. Its iOS source detects `NFCISO7816Tag` but never calls `sendCommand`. No maintained community plugin sends raw APDUs. The other two stacks need a native NFC module as well, so none of the three avoids native code for the card.

On the Rust side, `openpgp-card` takes a custom backend through `CardBackend` and `CardTransaction`. A backend sends single APDUs, and command chaining stays inside `openpgp-card`.

## Decision

The mobile app is built with Tauri 2 mobile and shares the React UI with the web and desktop clients.

We write a custom Tauri plugin with three commands: connect, transceive and close. On iOS it uses `NFCTagReaderSession` and `NFCISO7816Tag.sendCommand`, and the OpenPGP AID is listed under `com.apple.developer.nfc.readersession.iso7816.select-identifiers`. On Android it uses `IsoDep.transceive`. The plugin moves bytes only. All OpenPGP logic runs in Rust through an `openpgp-card` backend that calls the plugin, sharing code with the desktop PC/SC signer in [ADR 0021](0021-signature-format-and-signers.md).

Mobile is delivered in M4, together with push notifications.

## Consequences

The signing screen is written once in React and runs on every client. The native surface is small and limited to byte transport, which keeps the security-relevant parsing and signing in Rust. The mobile app inherits the constraints of a webview, which is acceptable for a review and signing surface. We own and maintain the NFC plugin on both platforms.
