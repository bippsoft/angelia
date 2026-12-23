-- The local owner account, its bootstrap token and login sessions under
-- ADR 0039. Every time follows ADR 0038, as an INTEGER of whole microseconds
-- since the Unix epoch in UTC, taken from the coordinator's clock and never
-- from the database's. Every token is stored as the 32-byte SHA-256 digest of
-- its text, never as the text itself.

-- The Argon2id hash of a local user's password, as a PHC string. Only users
-- under the `local` issuer have one, and the owner exists once one row does.
-- The prefix is compared with `=`, which is byte for byte under the BINARY
-- collation. LIKE would ignore ASCII case and accept `$ARGON2ID$`.
CREATE TABLE local_passwords (
    user_id TEXT NOT NULL PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    password_hash TEXT NOT NULL CHECK (substr(password_hash, 1, 10) = '$argon2id$'),
    updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- At most one pending bootstrap token. Completing the bootstrap deletes it.
CREATE TABLE bootstrap_token (
    id INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    token_hash BLOB NOT NULL CHECK (length(token_hash) = 32),
    issued_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (expires_at > issued_at)
) STRICT;

-- A session is valid while `expires_at` is later than the time the
-- coordinator presents it with.
CREATE TABLE sessions (
    token_hash BLOB NOT NULL PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (expires_at > created_at)
) STRICT, WITHOUT ROWID;

CREATE INDEX sessions_by_user ON sessions (user_id);
CREATE INDEX sessions_by_expiry ON sessions (expires_at);
