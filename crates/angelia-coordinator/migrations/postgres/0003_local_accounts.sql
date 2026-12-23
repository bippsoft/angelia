-- The local owner account, its bootstrap token and login sessions under
-- ADR 0039, the Postgres twin of `migrations/sqlite/0003_local_accounts.sql`.
-- Every time follows ADR 0038, as a `bigint` of whole microseconds since the
-- Unix epoch in UTC, taken from the coordinator's clock and never from the
-- database's. Every token is stored as the 32-byte SHA-256 digest of its
-- text in a `bytea`, never as the text itself.

-- The Argon2id hash of a local user's password, as a PHC string. Only users
-- under the `local` issuer have one, and the owner exists once one row does.
-- `starts_with` compares bytes, so the check is case-sensitive as on SQLite.
CREATE TABLE local_passwords (
    user_id uuid PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    password_hash text NOT NULL CHECK (starts_with(password_hash, '$argon2id$')),
    updated_at bigint NOT NULL
);

-- At most one pending bootstrap token. Completing the bootstrap locks this
-- row with SELECT ... FOR UPDATE and deletes it.
CREATE TABLE bootstrap_token (
    id integer PRIMARY KEY CHECK (id = 1),
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    issued_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    CHECK (expires_at > issued_at)
);

-- A session is valid while `expires_at` is later than the time the
-- coordinator presents it with.
CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    CHECK (expires_at > created_at)
);

CREATE INDEX sessions_by_user ON sessions (user_id);
CREATE INDEX sessions_by_expiry ON sessions (expires_at);
