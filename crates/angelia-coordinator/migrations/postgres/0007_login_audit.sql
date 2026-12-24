-- Login and credential events under ADR 0038 and ADR 0050, the Postgres twin
-- of `migrations/sqlite/0007_login_audit.sql`. This migration needs only the
-- audit tables of `0002_audit.sql`.
INSERT INTO audit_actions (name) VALUES
    ('password_login'),
    ('password_login_failed'),
    ('passkey_login'),
    ('passkey_login_failed'),
    ('logged_out'),
    ('passkey_registered'),
    ('passkey_removed');

INSERT INTO audit_subject_kinds (name) VALUES
    ('tenant'),
    ('passkey');

INSERT INTO audit_actor_kinds (name) VALUES
    ('client');

-- The client address as text, as on SQLite, so both backends store and
-- return the same string.
ALTER TABLE audit_events
    ADD COLUMN client_address text CHECK (client_address <> ''),
    ADD CONSTRAINT audit_events_client_actor
        CHECK (actor_kind <> 'client' OR client_address IS NOT NULL);
