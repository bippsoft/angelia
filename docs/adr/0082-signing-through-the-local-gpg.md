# 0082. Signing through the local gpg

- Status: Accepted
- Date: 2026-12-29

## Context

[ADR 0021](0021-signature-format-and-signers.md) has the desktop app sign through the local `gpg` first, and has the client hand the signer exactly the bytes it parsed. [ADR 0079](0079-signing-screen.md) added the signing screen and left Sign disabled until issue #64 adds a signer. Under [ADR 0060](0060-client-settings.md) the signer and the signing key are settings of the device, `signer` and `signing_key` in the desktop app's `client.json`, and an unset key means that `gpg` signs with its own default key. [ADR 0053](0053-desktop-app.md) has every command of the app named in `capabilities/main.json`. Under [ADR 0072](0072-bound-signing-requests.md) the daemon reads any error answer as a decline, keeps its message as the reason of `signing/report`, and drops a request after 15 minutes.

Issue #64 asks that the key come from the user's configuration, that a YubiKey touch prompt show while the app waits, and that timeouts and refusals return a clear error to the daemon. The design export of 2026-12-26 lets GnuPG's own pinentry take the PIN. Angelia shows a waiting state with a cancel action and the request's expiry, and reports GnuPG's error, including the case where only a terminal pinentry exists.

The pinned GnuPG 2.4.9 behaves as follows, as running it shows.

- `gpg --batch --no-tty --status-fd 2 --armor --detach-sign --output - --local-user <fingerprint>` signs what it reads on standard input, writes the armored signature to standard output, and reports `SIG_CREATED` on success. `--batch` still lets the agent start its pinentry.
- A key that `gpg` does not hold gives `INV_SGNR`, then `FAILURE sign 17` and "No secret key", and `gpg` exits with 2. A pinentry program that does not exist gives `FAILURE sign 67108949`.
- The low 16 bits of a `FAILURE` value are the error code of libgpg-error, whose 1.61 header names 11 for a bad passphrase, 17 for no secret key, 85 for no pinentry, 87 for a bad PIN, 99 for a cancelled operation, 112 for a card that is not present and 32870 for `ENOTTY`.
- With `cat` as the pinentry, the agent and `cat` each wait for the other, so `gpg` never finishes. After `gpg` was killed, no pinentry process of that home remained.

An app started from the Dock or the Finder on macOS runs with the short `PATH` of launchd, which holds no GnuPG from Homebrew, GPG Suite or Nix.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Key.** The Rust side reads `client.json` in the app's configuration directory at each signature. A `signer` other than `gpg` refuses to sign, since this build has no other signer. `signing_key` must be an OpenPGP fingerprint of 40 or 64 hexadecimal digits, spaces ignored, and it reaches `gpg` as `--local-user`. Without it `gpg` signs with its default key. The page never names a key, so script in the window cannot choose another one. No command writes `client.json` in this change, which the device store of ADR 0060 adds.

**Program.** The app runs the first `gpg` on `PATH`, and otherwise the first in `~/.nix-profile/bin`, `/etc/profiles/per-user/<user>/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/local/MacGPG2/bin`, `/run/current-system/sw/bin`, `/nix/var/nix/profiles/default/bin` and `/usr/bin`. It passes `--batch` and `--no-tty`, so `gpg` itself never prompts, while GnuPG's agent opens its pinentry for the PIN.

**Commands.** `capabilities/main.json` allows three new commands.

| Command | Arguments | Answer |
| --- | --- | --- |
| `gpg_key` | none | The fingerprint `signing_key` names, or null, and the user IDs of that secret key that are not revoked, expired or invalid |
| `gpg_sign` | the nonce and the payload | The armored detached signature over the payload's UTF-8 bytes |
| `gpg_cancel` | the nonce | Nothing. It stops the `gpg` that signs for the nonce |

The screen hands `gpg_sign` the payload of the same review its checks passed, so the bytes signed are the bytes it parsed. A nonce has one signature under way at a time.

**Waiting.** While `gpg` runs, the screen says it waits for `gpg`, asks for the PIN in GnuPG's own prompt and for a touch of the YubiKey when it blinks, and shows when the request expires, 15 minutes after it arrived. The screen cannot tell a PIN prompt from a wait for the touch, so it names both. Cancel replaces Sign and Decline. A signature that takes longer than 120 seconds stops `gpg`, and so does a request that expires while it runs.

**Outcomes.** Each outcome either ends the request or leaves it open for another try or a decline.

| Outcome | Request | Answer to the daemon |
| --- | --- | --- |
| A signature | Ends | The binding unchanged and the signature |
| `gpg` refuses, such as at a cancelled or wrong PIN | Ends | Error `-32013`, `error_code::SIGNER_FAILED`, with the reason |
| No signature in 120 seconds | Ends | Error `-32013` with the reason |
| Cancel in the app | Stays open | None |
| No `gpg`, or a `client.json` that does not parse | Stays open | None |

The reason names the cause that the code of `FAILURE` gives and the last line `gpg` printed, as in `gpg did not sign, since the PIN entry was cancelled (gpg: signing failed: Operation cancelled)`. No pinentry, a failed pinentry and `ENOTTY` from a pinentry that needs a terminal all ask the user to set `pinentry-program` in `gpg-agent.conf` to a graphical pinentry. The screen shows the reason after the request ends. Angelia never sees the PIN.

**Committer.** The screen compares the committer email of the payload with the user IDs `gpg_key` returns, by the rule of [ADR 0076](0076-verified-landing-by-fast-forward.md). A key without that email draws a warning that the daemon will refuse its signature, and it does not block signing. With no `signing_key` the screen names GnuPG's default key and cannot compare.

## Consequences

The protocol gains `error_code::SIGNER_FAILED`, and `packages/client` gains `errorCode.signerFailed`. The daemon reads the answer as a decline, as it reads any error, and its `signing/report` carries the reason to the audit log. A decline keeps `-32602` under ADR 0079.

A wrong PIN or a cancelled prompt ends the request, and the user starts the landing again. A user who needs longer than 120 seconds for the PIN and the touch starts again too.

The unit tests in `apps/desktop` sign with a real `gpg` and a key made in a temporary home, and verify the signature over the same bytes. They run `cat` as a pinentry that never answers, for the timeout and the cancel, and a missing path as no pinentry. The `desktop` check therefore needs GnuPG. No test drives a YubiKey, a touch or a graphical pinentry, and the message for a terminal pinentry comes from the error code alone, since no run confirmed which code a terminal pinentry returns without a terminal. The manual check of issue #64 covers those. Playwright runs the screen against a stand-in for the three commands.

ADR 0079 is amended, since Sign is enabled once the checks pass and the screen shows the expiry while it waits. ADR 0053 is amended for the three commands.
