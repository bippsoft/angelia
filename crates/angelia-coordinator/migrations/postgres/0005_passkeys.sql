-- Passkeys under ADR 0050, the Postgres twin of
-- `migrations/sqlite/0005_passkeys.sql`. Times are a `bigint` of whole
-- microseconds since the Unix epoch in UTC, and byte strings are `bytea`.

-- One registered credential, with the COSE key as the authenticator wrote it.
CREATE TABLE passkeys (
    credential_id bytea PRIMARY KEY CHECK (octet_length(credential_id) BETWEEN 1 AND 1023),
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    public_key bytea NOT NULL CHECK (octet_length(public_key) > 0),
    sign_count bigint NOT NULL CHECK (sign_count BETWEEN 0 AND 4294967295),
    created_at bigint NOT NULL,
    last_used_at bigint
);

CREATE INDEX passkeys_by_user ON passkeys (user_id, created_at);

-- A challenge for one ceremony, stored as the SHA-256 digest of its text.
-- Each purpose has its own cap on pending challenges.
CREATE TABLE passkey_challenges (
    challenge_hash bytea PRIMARY KEY CHECK (octet_length(challenge_hash) = 32),
    purpose text NOT NULL CHECK (purpose IN ('registration', 'authentication')),
    user_id uuid REFERENCES users (id) ON DELETE CASCADE,
    created_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    CHECK (expires_at > created_at),
    CHECK ((purpose = 'registration') = (user_id IS NOT NULL))
);

CREATE INDEX passkey_challenges_by_expiry ON passkey_challenges (expires_at);

CREATE INDEX passkey_challenges_by_purpose ON passkey_challenges (purpose);
