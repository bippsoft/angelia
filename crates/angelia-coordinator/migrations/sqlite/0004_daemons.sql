-- Daemon enrollment under ADR 0045. The owner mints a join token, a daemon
-- exchanges it once for a daemon id and a daemon token, and the owner can
-- revoke the daemon later. Times follow ADR 0038 as an INTEGER of whole
-- microseconds since the Unix epoch in UTC, and every token is stored as the
-- 32-byte SHA-256 digest of its text.

-- A join token is pending until a daemon uses it or it expires. Using it
-- deletes the row, so a second use finds nothing. `id` names the token in
-- the audit log, which keeps the record after the row is gone.
CREATE TABLE daemon_join_tokens (
    id TEXT NOT NULL PRIMARY KEY,
    token_hash BLOB NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    created_by TEXT NOT NULL REFERENCES users (id),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (expires_at > created_at)
) STRICT, WITHOUT ROWID;

CREATE INDEX daemon_join_tokens_by_expiry ON daemon_join_tokens (expires_at);

-- An enrolled daemon, bound to one tenant. A revoked daemon keeps its row,
-- since audit events refer to it, and loses its tokens.
CREATE TABLE daemons (
    id TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL CHECK (tenant <> ''),
    name TEXT CHECK (name <> ''),
    enrolled_by TEXT NOT NULL REFERENCES users (id),
    enrolled_at INTEGER NOT NULL,
    revoked_at INTEGER CHECK (revoked_at >= enrolled_at)
) STRICT, WITHOUT ROWID;

-- At most one current and one pending token per daemon. A rotation stores
-- the new token as pending, and the first use of the pending token makes it
-- current and deletes the old one, so one of the two always works.
CREATE TABLE daemon_tokens (
    token_hash BLOB NOT NULL PRIMARY KEY CHECK (length(token_hash) = 32),
    daemon_id TEXT NOT NULL REFERENCES daemons (id),
    slot TEXT NOT NULL CHECK (slot IN ('current', 'pending')),
    created_at INTEGER NOT NULL,
    UNIQUE (daemon_id, slot)
) STRICT, WITHOUT ROWID;

-- The audit actions, subject kinds and actor kind of ADR 0045.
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

-- The daemon an event concerns, which ADR 0038 left to enrollment. A daemon
-- actor and a daemon subject both name this column, so a daemon actor needs
-- it, and a daemon subject's id must equal it.
ALTER TABLE audit_events ADD COLUMN daemon_id TEXT REFERENCES daemons (id)
    CHECK (actor_kind <> 'daemon' OR daemon_id IS NOT NULL)
    CHECK (subject_kind <> 'daemon' OR (daemon_id IS NOT NULL AND subject_id = daemon_id));

CREATE INDEX audit_events_by_daemon ON audit_events (daemon_id);
