-- The landing a `landed` event records under ADR 0054 and ADR 0076, the
-- Postgres twin of `migrations/sqlite/0010_landing_audit.sql`. This
-- migration needs only the audit tables of `0002_audit.sql`.
ALTER TABLE audit_events
    ADD COLUMN landing_repository text CHECK (landing_repository <> ''),
    ADD COLUMN landing_target text CHECK (landing_target <> ''),
    ADD COLUMN landing_commit text CHECK (landing_commit <> ''),
    ADD COLUMN landing_signer text CHECK (landing_signer <> ''),
    ADD CONSTRAINT audit_events_landing_whole CHECK (
        (landing_repository IS NULL) = (landing_target IS NULL)
        AND (landing_target IS NULL) = (landing_commit IS NULL)
        AND (landing_commit IS NULL) = (landing_signer IS NULL)
    ),
    ADD CONSTRAINT audit_events_landing_action
        CHECK (action = 'landed' OR landing_signer IS NULL);
