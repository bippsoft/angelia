# 0024. Mobile stack

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-22, USB-C transport added

## Context

The mobile app is a review and signing surface first. It must render the same review and signing screens as the desktop app, and it must sign with a YubiKey held against the phone over NFC or plugged into its USB-C port. Three stacks were considered: Tauri 2 mobile, React Native, and native Swift and Kotlin apps reaching a Rust core through `uniffi`.

The official Tauri 2 NFC plugin offers only `isAvailable`, `scan` and `write`, which read and write NDEF. Its iOS source detects `NFCISO7816Tag` but never calls `sendCommand`. No maintained community plugin sends raw APDUs over NFC or USB. The other two stacks need native card modules as well, so none of the three avoids native code for the card.

On the Rust side, `openpgp-card` takes a custom backend through `CardBackend` and `CardTransaction::transmit`. A backend sends single APDUs and reports its limits through `limit_card_caps`, while command chaining and `61xx` GET RESPONSE handling stay inside `openpgp-card`. A transport that can connect, transceive and close is therefore enough for every path.

Both platforms expose raw APDUs over USB-C. On iOS 16 and later, CryptoTokenKit's `TKSmartCardSlotManager` and `TKSmartCard.transmit` reach a USB-C smart card, given the `com.apple.security.smartcard` entitlement. On Android, the USB host API reaches the key over CCID, and Yubico's Apache-2.0 `yubikit-android` 3.4.0 wraps it as `UsbSmartCardConnection` with host-side T=1 framing. Lightning keys such as the 5Ci are reachable only through External Accessory, which requires Yubico to register the app under its MFi product plan and issue a PPID.

## Decision

The mobile app is built with Tauri 2 mobile and shares the React UI with the web and desktop clients.

We write one custom Tauri plugin with a single transport contract: `connect`, `transceive`, `close`, and a capabilities record giving extended-length support and maximum command and response sizes. One Rust `CardBackend` sits on that contract and feeds the capabilities into `limit_card_caps`. The plugin moves bytes only. All OpenPGP logic runs in Rust through `openpgp-card`, sharing code with the desktop PC/SC signer in [ADR 0021](0021-signature-format-and-signers.md).

The contract has four implementations.

1. **iOS NFC:** `NFCTagReaderSession` and `NFCISO7816Tag.sendCommand`, with the OpenPGP AID listed under `com.apple.developer.nfc.readersession.iso7816.select-identifiers`.
2. **iOS USB-C:** `TKSmartCardSlotManager` and `TKSmartCard.transmit`, written directly against CryptoTokenKit, with the `com.apple.security.smartcard` entitlement and a minimum of iOS 16.
3. **Android NFC:** `IsoDep.transceive`.
4. **Android USB-C:** `UsbSmartCardConnection` from `yubikit-android`, used as transport only, since reimplementing CCID and T=1 would duplicate it.

The PIN is collected before a card session opens, because iOS limits NFC sessions in time. Lightning is not supported until Yubico has registered the app and issued a PPID. Desktop keeps `card-backend-pcsc`, which already covers USB keys through PC/SC.

Mobile is delivered in M4, together with push notifications.

## Consequences

The signing screen is written once in React and runs on every client. The native surface is limited to byte transport in four small implementations, which keeps the security-relevant parsing and signing in Rust. `yubikit-android` becomes an Apache-2.0 native dependency of the plugin. Android shows a USB permission prompt on each connect. The mobile app inherits the constraints of a webview, which is acceptable for a review and signing surface.

Two items stay open until they are tested on hardware. Whether an NFC tap satisfies the YubiKey OpenPGP touch policy is unconfirmed. On iOS, a connected NFC tag is reported to drop after about 20 seconds, against the key's 15 second touch wait. Touch-required signing over iOS NFC is treated as unverified until an M4 hardware test settles both. The current `openpgp-card` release is 0.8.0, and the backend targets whichever release M4 starts on.
