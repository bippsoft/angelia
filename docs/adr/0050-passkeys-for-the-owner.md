# 0050. Passkeys for the owner

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-24, login and credential events in the audit log of ADR 0038, and the registration and removal events in the transaction of their change
- Amended: 2026-12-26, the logout event in the transaction of the session deletion

## Context

[ADR 0011](0011-identity-and-authentication.md) lets the owner of the first slice log in with a passkey or a password. [ADR 0039](0039-local-owner-bootstrap-and-sessions.md) built the password, and [ADR 0043](0043-client-server-and-websocket-transport.md) built the login endpoint, the session cookie and the login limits. Issue #24 adds WebAuthn registration and login for the owner beside the password, with each credential stored against the user that holds the `(issuer, subject)` identity of [ADR 0035](0035-storage-trait-and-runtime-queries.md).

A WebAuthn relying party checks four things the browser and the authenticator produce. The client data is JSON naming the ceremony, the challenge and the origin. The authenticator data holds a SHA-256 digest of the relying party id, flags for user presence and user verification, and a signature counter. A registration adds the credential id and a COSE public key inside a CBOR attestation object. A login adds a signature over the authenticator data and the digest of the client data. The W3C Web Authentication Level 3 recommendation defines each step, and COSE keys come from RFC 9052 and RFC 9053.

Two Rust libraries implement the relying party side.

- **`webauthn-rs` 0.6.3** is MPL-2.0, which the allow list of [ADR 0002](0002-license-split.md) does not hold. Its core crate also brings `thiserror` 1, `base64` 0.21 and `nom` 7, each a second version that `multiple-versions = "deny"` refuses.
- **`webauthn_rp` 0.3.0** is MIT or Apache-2.0. It verifies signatures with `p256` 0.13, `p384` 0.13, `ed25519-dalek` 2 and `rsa` 0.9, which bring the `digest` 0.10 and `sha2` 0.10 line beside the 0.11 line the workspace already uses, and with them a second RustCrypto stack.

The coordinator already links aws-lc-rs through rustls under [ADR 0034](0034-rustls-crypto-provider.md), and aws-lc-rs verifies ECDSA, Ed25519 and RSA signatures.

The attestation object, the credential public key and the extension outputs are CBOR of RFC 8949, and the key is a COSE key. Two Apache-2.0 crates read these formats without the rest of a relying party. `ciborium` 0.2.2 decodes CBOR into a generic value, and `coset` 0.4.2 turns such a value into a typed COSE key. Together they add `ciborium-io`, `ciborium-ll`, `half` and `crunchy`, none of them a second version of a crate the workspace holds.

## Decision

**Implementation.** The coordinator implements the relying party checks in `angelia_coordinator::passkey` from the recommendation and the RFCs. ADR 0003 governs behavior taken from another project, and here the source is the standards themselves. Signatures are checked with aws-lc-rs, which `Cargo.toml` names directly with only its `aws-lc-sys` feature.

**CBOR and COSE.** `ciborium` decodes the attestation object, and it measures the credential public key and the extension outputs inside the authenticator data, with nesting limited to 16 levels. `coset` reads the credential public key, and `passkey::key` checks its algorithm, curve and lengths and hands it to aws-lc-rs. A general decoder accepts tags, floats and indefinite lengths, which an authenticator has no reason to send. The coordinator reads only fixed members of fixed types, so such an item fails the type check where it matters and is ignored where it does not. `ciborium` keeps a repeated map key, so the coordinator refuses an attestation object that repeats one, and `coset` refuses a key that repeats a label, so each accepted object and key has one reading. Parsing is the part of the relying party most exposed to malformed input, and decoders maintained outside this repository leave the hand-written code to the checks the recommendation assigns the relying party. A hand-written decoder of the subset WebAuthn uses was the alternative, and it took 355 lines with its tests.

**Algorithms.** Registration asks for ES256, EdDSA and RS256, in that order, which covers platform authenticators and security keys. ES256 must be on P-256 and EdDSA on Ed25519. An RS256 modulus must have 2048 to 8192 bits.

**Relying party.** `webauthn.rpId` names the relying party id and `webauthn.origins` the origins the web client is served from. Passkeys are off while `webauthn.rpId` is unset, and an origin without an id fails at start. The id must be a lower-case domain name, since browsers refuse an IP address as an id. Each origin must be `https`, or `http` on `localhost` or a name under it, which browsers treat as a secure context. Its host must equal the id or lie under it, and it carries no path, query or credentials. Origins default to `https://` followed by the id. The coordinator compares the origin in the client data with the configured list in serialized form, so the port is part of the match. `ANGELIA_COORDINATOR_WEBAUTHN__ORIGINS` gives the origins comma-separated, as `trustedProxies` does. Deriving the id from `Host` was the alternative, and an explicit setting keeps the id stable behind a proxy that rewrites the header.

**User verification.** Registration and login require user verification, and the coordinator refuses authenticator data whose UV flag is clear. A passkey then stands for two factors, the device and its PIN or biometric, which a password of at least 15 characters does not.

**Discoverable credentials.** Registration requires a resident key, and login options name no credential. The owner logs in without a username, and the authenticator offers the passkeys it holds for the id. The user handle is the 16 bytes of the user id, which names no person. A login response must carry the handle, and it must match the passkey's user.

**Attestation.** Registration asks for `none`, and the coordinator accepts only an attestation object whose `fmt` is the text `none` and whose `attStmt` is an empty map, which is what a browser sends for that request. Any other format carries a statement the coordinator would not check, so it is refused instead of read past. Registration already needs the owner's session and password, so attestation would add a check of the device maker and no check of the person.

**Ceremonies.** Each ceremony is an options request and a finishing request. The options carry 32 random bytes as the challenge, and storage keeps the SHA-256 digest of its base64url text for five minutes, the timeout the options also give the browser. The finishing request reads the challenge from the client data and deletes it before it checks anything else, so a challenge answers once. Challenges live in the database and not in memory, so a finishing request may reach another replica under [ADR 0009](0009-load-balancing-readiness.md). Login and registration challenges have separate caps. At most 1024 login challenges and 32 registration challenges are pending, and an options request beyond its cap is refused with 503 `busy`. Unauthenticated login options requests therefore cannot block the owner from registering a passkey once the password is accepted. Each request for options deletes expired challenges first.

The coordinator checks the client data type, the challenge, the origin and that `crossOrigin` is not true and `topOrigin` is absent, so a page framed by another site cannot run a ceremony. It checks the relying party digest, user presence, user verification and that the backup state flag is not set without the backup eligible flag. `id` must be the base64url form of `rawId`, and a registration's credential id must equal the one in the authenticator data. A login's authenticator data must not set the AT flag, since only a registration carries a credential.

**Signature counter.** A login stores the counter and the time of use only when the counter advances past the stored one, or when both are 0, which is how synced passkeys report. A counter that goes back fails the login, since a cloned authenticator signs with a count the original has passed. The update is one conditional statement, so two logins with one count do not both pass.

**Endpoints.** The paths extend the table of ADR 0043, and every answer follows its JSON and `Cache-Control` rules.

| Method | Path | Caller | Answer |
| --- | --- | --- | --- |
| `GET` | `/api/v1/passkeys` | session | `passkeys`, each with `id`, `created_at` and `last_used_at` |
| `POST` | `/api/v1/passkeys/register/options` | session, `password` | Creation options |
| `POST` | `/api/v1/passkeys/register` | session | 201 with the new passkey |
| `POST` | `/api/v1/passkeys/remove` | session, `id`, `password` | 204, or 404 `unknown_passkey` |
| `POST` | `/api/v1/passkeys/login/options` | anyone | Request options |
| `POST` | `/api/v1/passkeys/login` | anyone | `token` and `session`, as `/api/v1/login` |

The options and responses use the JSON forms of the recommendation, with binary members in unpadded base64url. `GET /api/v1/status` gains `passkeys`, which is true when `webauthn.rpId` is set. With passkeys off, each passkey path answers 404 `passkeys_disabled`.

**Registration and removal need the password.** The registration options request and the removal request carry the password, which `Accounts::check_password` verifies for the session's own user under the login limits of ADR 0043, with a password check slot. A wrong password answers 403 `invalid_credentials`. A session lasts seven days, and without this check a stolen session token could add a passkey that outlives it or remove the owner's passkeys. Removal deletes the passkey only when it belongs to the session's user, and an id the user does not hold answers 404 `unknown_passkey`. A removed passkey stays on the authenticator, and a login with it is refused as an unknown credential. A refused registration answers 400 `unknown_challenge` or `invalid_passkey` with the reason, or 409 `passkey_exists`, since the caller is the authenticated owner.

**Login limits.** A passkey login drains the same two token buckets as a password login. The options request is refused with 429 while either bucket is empty, and it takes a token from a third bucket per client address, through `LoginLimits::options`. That bucket holds 10 tokens and gains one every 6 seconds, and no request gives its token back, since each one stores a challenge. One address then stores at most 60 login challenges in the five minutes a challenge lives, so filling the 1024 takes at least 18 addresses. A login asks for options once, and a cancelled and retried prompt asks again, so the burst leaves room for a person retrying. The options buckets are tracked for at most 4096 addresses, as the login buckets are. The finishing request takes a token from both buckets before it reads the challenge, through `LoginLimits::begin_passkey`, and gives them back when the login succeeds. It takes no password check slot, since a signature check costs microseconds and holds no memory to speak of. Any refusal answers 401 `invalid_passkey` with one message, and the log line names the reason.

**Audit.** Password logins, passkey logins, failed attempts of each, logouts, and passkey registration and removal append events to the audit log of [ADR 0038](0038-audit-log-schema-and-api.md), each with the client address of ADR 0043. `Accounts::login` writes the password events, and `Passkeys` writes the login events. `AuthStorage::delete_session` writes the logout event, and `PasskeyStorage::add_passkey` and `PasskeyStorage::remove_passkey` write the registration and removal events.

| Action | Actor | Subject |
| --- | --- | --- |
| `password_login` | user | tenant |
| `password_login_failed` | client | tenant |
| `passkey_login` | user | passkey |
| `passkey_login_failed` | client | tenant |
| `logged_out` | user | tenant |
| `passkey_registered` | user | passkey |
| `passkey_removed` | user | passkey |

A failed attempt names neither the user nor the credential it presented. Its actor is the `client` kind, which only the address names, and its subject is the tenant. The username of a failed password login is text the client chose, and a person who types the password into the username field would put it in the log, so the username stays out. An unknown credential id is text the client chose as well, up to 1023 bytes. A wrong password and an unknown username therefore give the same row, which tells the owner when and from where logins failed and not which account was tried. A refused registration, and a wrong password before a registration or removal, are logged and not audited.

Only an attempt that passed the login limits writes a failure row. A request refused with 429 or 503 writes nothing, nor does a body that does not parse or a login options request, which checks no credential. Every failed attempt of either kind takes a token from the global bucket of ADR 0043, which holds 20 and gains one every 3 seconds, so failure rows grow by at most about 28,800 a day however many addresses an attacker holds. A failure row has fixed columns and no text the client chose, so its size is bounded as well. A logout writes a row only when it ends a session that was valid, and of two logouts of one session only the one that deletes it writes a row.

A login appends its event after the credential is checked and before the session is issued, so a login whose session fails to store still has its event. A registration or a removal writes its event in the same transaction as the change, as enrollment does under [ADR 0045](0045-daemon-enrollment-and-join-tokens.md). A failed append rolls the change back and answers 500, and the error log line names it. A removal that deletes nothing writes no event. A logout writes its event in the transaction that deletes the session, and a failed append leaves the session valid. A failed logout still closes the session's connections, since an error from the commit leaves unknown whether the session is gone.

**Storage.** `PasskeyStorage` in `storage::passkey` joins the supertraits of `Storage`, and `storage_tests!` expands its cases in `storage::passkey::conformance` for both backends. Migration `0005_passkeys.sql` adds `passkeys`, keyed by the credential id of 1 to 1023 bytes and referring to `users (id)`, with the COSE key as the authenticator wrote it, the counter and the times. `last_used_at` has no check against `created_at`, since two replicas can disagree on the time and a login may record an earlier time than its registration did. It also adds `passkey_challenges`, keyed by the challenge digest, whose `purpose` is `registration` with a user or `authentication` without one. `put_passkey_challenge` counts pending challenges of the new one's purpose only, and an index on `purpose` serves that count. `remove_passkey` deletes by credential id and user together, on the durable connection of [ADR 0056](0056-sqlite-synchronous-setting.md) on SQLite, while `add_passkey` stays at `NORMAL`. A challenge is taken with one `DELETE ... RETURNING`, so of two concurrent callers at most one receives it. Times follow ADR 0038 on both backends.

**Web client.** The login screen offers "Log in with a passkey" when the status says passkeys are on. The shell's home lists the owner's passkeys and adds one after the password. Each listed passkey has a Remove button, which asks for the password before it removes the passkey. `@angelia/client` converts options and credentials to and from their JSON forms itself, since `PublicKeyCredential.toJSON()` and `parseCreationOptionsFromJSON` are missing from some webviews the desktop app of #62 may run in.

**Browser tests.** `apps/web/e2e/passkey.spec.ts` adds a virtual authenticator through the Chromium DevTools protocol, with resident keys and user verification. One test adds a passkey after a wrong and then the right password, checks that a second registration on the same authenticator is excluded, logs out and logs in with the passkey. A second adds a passkey, removes it after a wrong and then the right password, and checks that the authenticator still holds the credential and that the login with it is refused. A third plants a credential the coordinator never registered and checks that the login is refused and the password still works. These tests start the coordinator with `localhost` as the id and load the page from `http://localhost`, since Chromium refuses `127.0.0.1` as an id. The other tests run with passkeys off, as before.

## Consequences

The owner can log in with a platform passkey or a security key once `webauthn.rpId` is set. A NixOS deployment sets `services.angelia-coordinator.settings.webauthn.rpId` and, when the origin is not `https://` followed by the id, `webauthn.origins`. A passkey is bound to its id, so changing `webauthn.rpId` leaves every registered passkey unusable, and the owner logs in with the password and registers again.

The WebAuthn checks are code in this repository, and a mistake in them is ours to find. A flaw in `ciborium` or `coset` reaches the coordinator through unauthenticated login requests, so their advisories matter to `cargo deny check` as rustls's do. The unit tests drive both ceremonies with a software authenticator for each algorithm, and the browser tests drive Chromium's own client and authenticator. Attestation formats, the large blob and PRF extensions, and authenticator metadata stay out until a decision needs them.

The owner removes a passkey from the list after giving the password. The first slice has no way to name a passkey, and the list shows only when each was added and last used. Every login, failed login and logout, and every registration and removal of a passkey, is in the audit log of ADR 0038 with its client address. An attack held at the global login limit adds about 28,800 rows a day, and the same attack already refuses the owner's logins under ADR 0043. Retention of those rows belongs to M5 under ADR 0014.

A Postgres deployment can pass either cap by the number of concurrent options requests, since the count and the insert run under READ COMMITTED. The caps bound the table and are not exact.

An attacker with 18 or more addresses can still fill the 1024 pending login challenges and refuse passkey logins for up to five minutes, while the password login and passkey registration keep working. An attacker with more than 4096 addresses also escapes the options buckets. An attacker who exhausts the global login bucket already refuses both kinds of login for up to a minute under ADR 0043.

Two gaps are known and left for later work.

- **Flags.** A passkey row stores no BE, BS or UV flag from registration. The recommendation suggests keeping them, so a relying party can notice a credential whose backup eligibility changed or that was registered without user verification. The coordinator requires UV at every ceremony, so the UV flag adds nothing today, and a change of BE between ceremonies passes unnoticed.
- **Timing.** A login with an unknown credential id is refused after one lookup and before any signature check, while a known id costs a signature check. The time of the answer therefore tells a caller whether an id is registered. Credential ids are random and name no user, and the answer body is the same `invalid_passkey` in both cases.
