-- Login and credential events under ADR 0038 and ADR 0050. This migration
-- needs only the audit tables of `0002_audit.sql`.
INSERT INTO audit_actions (name) VALUES
    ('password_login'),
    ('password_login_failed'),
    ('passkey_login'),
    ('passkey_login_failed'),
    ('logged_out'),
    ('passkey_registered'),
    ('passkey_removed');

-- A tenant is the subject of a login, a failed login and a logout, by its
-- id. A passkey is the subject of its own events, by its credential id in
-- unpadded base64url.
INSERT INTO audit_subject_kinds (name) VALUES
    ('tenant'),
    ('passkey');

-- A client that has not authenticated, which only its address names.
INSERT INTO audit_actor_kinds (name) VALUES
    ('client');

-- The address of the client a request came from, after the trusted proxy
-- rules of ADR 0043, in the text form Rust's `IpAddr` writes. A client actor
-- needs it, and an event from a person's request may carry it.
ALTER TABLE audit_events ADD COLUMN client_address TEXT
    CHECK (client_address <> '')
    CHECK (actor_kind <> 'client' OR client_address IS NOT NULL);
