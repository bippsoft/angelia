-- Passkeys under ADR 0050. A passkey is a WebAuthn credential that belongs
-- to one user by the user id, so it follows the `(issuer, subject)` identity
-- that the user holds. Times follow ADR 0038 as an INTEGER of whole
-- microseconds since the Unix epoch in UTC.

-- One registered credential. `public_key` is the COSE key as the
-- authenticator wrote it, which the coordinator parses again at each login.
-- WebAuthn caps a credential id at 1023 bytes. The table keeps its rowid,
-- since a row with a long id and an RSA key can pass the size at which
-- SQLite recommends `WITHOUT ROWID`.
CREATE TABLE passkeys (
    credential_id BLOB NOT NULL PRIMARY KEY CHECK (length(credential_id) BETWEEN 1 AND 1023),
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    public_key BLOB NOT NULL CHECK (length(public_key) > 0),
    sign_count INTEGER NOT NULL CHECK (sign_count BETWEEN 0 AND 4294967295),
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
) STRICT;

CREATE INDEX passkeys_by_user ON passkeys (user_id, created_at);

-- A challenge the coordinator issued for one ceremony, stored as the 32-byte
-- SHA-256 digest of its base64url text. Finishing the ceremony deletes it, so
-- a challenge answers once. A registration names the user it adds a passkey
-- to, and a login names no user, since the passkey identifies the user.
-- Each purpose has its own cap on pending challenges, which the index on
-- `purpose` counts.
CREATE TABLE passkey_challenges (
    challenge_hash BLOB NOT NULL PRIMARY KEY CHECK (length(challenge_hash) = 32),
    purpose TEXT NOT NULL CHECK (purpose IN ('registration', 'authentication')),
    user_id TEXT REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (expires_at > created_at),
    CHECK ((purpose = 'registration') = (user_id IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX passkey_challenges_by_expiry ON passkey_challenges (expires_at);

CREATE INDEX passkey_challenges_by_purpose ON passkey_challenges (purpose);
