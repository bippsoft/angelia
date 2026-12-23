-- The append-only audit log under ADR 0014 and ADR 0038.
--
-- Actions, subject kinds and actor kinds are closed sets held in lookup
-- tables, so a later migration extends a set with one INSERT. SQLite cannot
-- alter a CHECK constraint without rebuilding the table, which an audit table
-- should never need.
CREATE TABLE audit_actions (
    name TEXT NOT NULL PRIMARY KEY CHECK (name <> '')
) STRICT, WITHOUT ROWID;

INSERT INTO audit_actions (name) VALUES
    ('approval_allowed'),
    ('approval_rejected'),
    ('signing_requested'),
    ('signing_completed'),
    ('signing_declined'),
    ('landed');

CREATE TABLE audit_subject_kinds (
    name TEXT NOT NULL PRIMARY KEY CHECK (name <> '')
) STRICT, WITHOUT ROWID;

INSERT INTO audit_subject_kinds (name) VALUES
    ('approval'),
    ('signing_request'),
    ('task');

CREATE TABLE audit_actor_kinds (
    name TEXT NOT NULL PRIMARY KEY CHECK (name <> '')
) STRICT, WITHOUT ROWID;

INSERT INTO audit_actor_kinds (name) VALUES
    ('user'),
    ('rule'),
    ('coordinator');

-- `id` is the append order. `recorded_at` is the time the coordinator
-- appended the row, in whole microseconds since the Unix epoch in UTC.
--
-- The actor is a kind and one column per kind of reference. A user actor
-- fills `actor_user_id`. A rule actor fills `actor_rule_id` and also
-- `actor_user_id` with the user the rule answers for, so the row still names
-- that user after the rule is revoked. The coordinator itself fills neither.
-- The table checks tie each column to its kind, so a NULL user id always
-- means an actor that is not a user and never a lost reference.
--
-- The subject has no foreign key, since an approval item lives in a thread
-- on the daemon and other subjects arrive with their own issues. An approval
-- is identified by its item id within `subject_thread`.
CREATE TABLE audit_events (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    recorded_at INTEGER NOT NULL,
    actor_kind TEXT NOT NULL REFERENCES audit_actor_kinds (name),
    actor_user_id TEXT REFERENCES users (id),
    actor_rule_id TEXT CHECK (actor_rule_id <> ''),
    action TEXT NOT NULL REFERENCES audit_actions (name),
    subject_kind TEXT NOT NULL REFERENCES audit_subject_kinds (name),
    subject_id TEXT NOT NULL CHECK (subject_id <> ''),
    subject_thread TEXT CHECK (subject_thread <> ''),
    CHECK ((actor_user_id IS NOT NULL) = (actor_kind IN ('user', 'rule'))),
    CHECK ((actor_rule_id IS NOT NULL) = (actor_kind = 'rule')),
    CHECK ((subject_thread IS NOT NULL) = (subject_kind = 'approval'))
) STRICT;

CREATE INDEX audit_events_by_time ON audit_events (recorded_at);
CREATE INDEX audit_events_by_subject ON audit_events (subject_kind, subject_id, subject_thread);
CREATE INDEX audit_events_by_user ON audit_events (actor_user_id);
CREATE INDEX audit_events_by_rule ON audit_events (actor_rule_id);

-- SQLite itself refuses to change or remove a row. `INSERT OR REPLACE` with
-- an existing id deletes the old row without firing delete triggers while
-- recursive triggers are off, which is the default, so a third trigger
-- refuses an insert whose id is already taken. In a BEFORE INSERT trigger
-- `NEW.id` reads -1 when SQLite assigns the id, and the check on `id` keeps
-- every stored id positive.
CREATE TRIGGER audit_events_reject_update
BEFORE UPDATE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit events are append-only');
END;

CREATE TRIGGER audit_events_reject_delete
BEFORE DELETE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit events are append-only');
END;

CREATE TRIGGER audit_events_reject_replace
BEFORE INSERT ON audit_events
WHEN EXISTS (SELECT 1 FROM audit_events WHERE id = NEW.id)
BEGIN
    SELECT RAISE(ABORT, 'audit events are append-only');
END;
