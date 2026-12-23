-- Daemon enrollment under ADR 0045, the Postgres twin of
-- `migrations/sqlite/0004_daemons.sql`. Times are a `bigint` of whole
-- microseconds since the Unix epoch in UTC, and every token is stored as the
-- 32-byte SHA-256 digest of its text in a `bytea`.

-- A join token is pending until a daemon uses it or it expires. Using it
-- locks the row with SELECT ... FOR UPDATE and deletes it.
CREATE TABLE daemon_join_tokens (
    id uuid PRIMARY KEY,
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    created_by uuid NOT NULL REFERENCES users (id),
    created_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    CHECK (expires_at > created_at)
);

CREATE INDEX daemon_join_tokens_by_expiry ON daemon_join_tokens (expires_at);

-- An enrolled daemon, bound to one tenant. A revoked daemon keeps its row.
CREATE TABLE daemons (
    id uuid PRIMARY KEY,
    tenant text NOT NULL CHECK (tenant <> ''),
    name text CHECK (name <> ''),
    enrolled_by uuid NOT NULL REFERENCES users (id),
    enrolled_at bigint NOT NULL,
    revoked_at bigint CHECK (revoked_at >= enrolled_at)
);

-- At most one current and one pending token per daemon, as on SQLite.
CREATE TABLE daemon_tokens (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    daemon_id uuid NOT NULL REFERENCES daemons (id),
    slot text NOT NULL CHECK (slot IN ('current', 'pending')),
    created_at bigint NOT NULL,
    UNIQUE (daemon_id, slot)
);

INSERT INTO audit_actions (name) VALUES
    ('join_token_created'),
    ('daemon_enrolled'),
    ('daemon_token_rotated'),
    ('daemon_revoked');

INSERT INTO audit_subject_kinds (name) VALUES
    ('daemon'),
    ('join_token');

INSERT INTO audit_actor_kinds (name) VALUES
    ('daemon');

-- The daemon an event concerns. A `uuid` prints in the hyphenated lower-case
-- form that `subject_id` holds, so the two compare as text.
ALTER TABLE audit_events
    ADD COLUMN daemon_id uuid REFERENCES daemons (id),
    ADD CONSTRAINT audit_events_daemon_actor
        CHECK (actor_kind <> 'daemon' OR daemon_id IS NOT NULL),
    ADD CONSTRAINT audit_events_daemon_subject
        CHECK (subject_kind <> 'daemon' OR (daemon_id IS NOT NULL AND subject_id = daemon_id::text));

CREATE INDEX audit_events_by_daemon ON audit_events (daemon_id);
