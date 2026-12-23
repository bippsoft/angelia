-- The append-only audit log under ADR 0014 and ADR 0038, the Postgres twin
-- of `migrations/sqlite/0002_audit.sql`.
--
-- Actions, subject kinds and actor kinds are closed sets held in lookup
-- tables, so a later migration extends a set with one INSERT in each backend.
CREATE TABLE audit_actions (
    name text PRIMARY KEY CHECK (name <> '')
);

INSERT INTO audit_actions (name) VALUES
    ('approval_allowed'),
    ('approval_rejected'),
    ('signing_requested'),
    ('signing_completed'),
    ('signing_declined'),
    ('landed');

CREATE TABLE audit_subject_kinds (
    name text PRIMARY KEY CHECK (name <> '')
);

INSERT INTO audit_subject_kinds (name) VALUES
    ('approval'),
    ('signing_request'),
    ('task');

CREATE TABLE audit_actor_kinds (
    name text PRIMARY KEY CHECK (name <> '')
);

INSERT INTO audit_actor_kinds (name) VALUES
    ('user'),
    ('rule'),
    ('coordinator');

-- `id` is the append order, assigned by an identity column that refuses an
-- explicit value. `recorded_at` is the time the coordinator appended the
-- row, in whole microseconds since the Unix epoch in UTC, as a `bigint` so
-- that both backends store the same integer.
--
-- The actor and subject columns and their checks match the SQLite table. A
-- user actor fills `actor_user_id`, a rule actor fills `actor_rule_id` and
-- the user it answers for, and the coordinator fills neither. An approval is
-- identified by its item id within `subject_thread`.
CREATE TABLE audit_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    recorded_at bigint NOT NULL,
    actor_kind text NOT NULL REFERENCES audit_actor_kinds (name),
    actor_user_id uuid REFERENCES users (id),
    actor_rule_id text CHECK (actor_rule_id <> ''),
    action text NOT NULL REFERENCES audit_actions (name),
    subject_kind text NOT NULL REFERENCES audit_subject_kinds (name),
    subject_id text NOT NULL CHECK (subject_id <> ''),
    subject_thread text CHECK (subject_thread <> ''),
    CHECK ((actor_user_id IS NOT NULL) = (actor_kind IN ('user', 'rule'))),
    CHECK ((actor_rule_id IS NOT NULL) = (actor_kind = 'rule')),
    CHECK ((subject_thread IS NOT NULL) = (subject_kind = 'approval'))
);

CREATE INDEX audit_events_by_time ON audit_events (recorded_at);
CREATE INDEX audit_events_by_subject ON audit_events (subject_kind, subject_id, subject_thread);
CREATE INDEX audit_events_by_user ON audit_events (actor_user_id);
CREATE INDEX audit_events_by_rule ON audit_events (actor_rule_id);

-- Postgres itself refuses to change or remove a row. The triggers fire once
-- per statement, so an UPDATE or DELETE fails even when it matches no row,
-- and TRUNCATE, which fires no row trigger, is refused as well. An
-- `INSERT ... ON CONFLICT DO UPDATE` fires the UPDATE statement trigger.
-- A role that owns the table can still drop the triggers, as ADR 0038 notes.
CREATE FUNCTION audit_events_reject_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit events are append-only';
END;
$$;

CREATE TRIGGER audit_events_reject_update
BEFORE UPDATE ON audit_events
FOR EACH STATEMENT EXECUTE FUNCTION audit_events_reject_change();

CREATE TRIGGER audit_events_reject_delete
BEFORE DELETE ON audit_events
FOR EACH STATEMENT EXECUTE FUNCTION audit_events_reject_change();

CREATE TRIGGER audit_events_reject_truncate
BEFORE TRUNCATE ON audit_events
FOR EACH STATEMENT EXECUTE FUNCTION audit_events_reject_change();
