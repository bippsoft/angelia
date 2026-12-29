-- The landing a `landed` event records under ADR 0054 and ADR 0076. The
-- daemon reports the repository, the target ref, the landed commit and the
-- fingerprint of the key whose signature it verified, and the coordinator
-- appends them in the transaction that moves the task to `landed`. This
-- migration needs only the audit tables of `0002_audit.sql`.
ALTER TABLE audit_events ADD COLUMN landing_repository TEXT
    CHECK (landing_repository <> '');
ALTER TABLE audit_events ADD COLUMN landing_target TEXT
    CHECK (landing_target <> '');
ALTER TABLE audit_events ADD COLUMN landing_commit TEXT
    CHECK (landing_commit <> '');
-- The four columns are set together, and only on a `landed` event.
ALTER TABLE audit_events ADD COLUMN landing_signer TEXT
    CHECK (landing_signer <> '')
    CHECK (
        (landing_repository IS NULL) = (landing_target IS NULL)
        AND (landing_target IS NULL) = (landing_commit IS NULL)
        AND (landing_commit IS NULL) = (landing_signer IS NULL)
    )
    CHECK (action = 'landed' OR landing_signer IS NULL);
