-- The refusal of a signing request or of an answer to one, under ADR 0072.
-- This migration needs only the audit tables of `0002_audit.sql`.
INSERT INTO audit_actions (name) VALUES
    ('signing_rejected');
