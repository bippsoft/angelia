-- The approval rules of ADR 0019 under ADR 0081. Times follow ADR 0038 as
-- an INTEGER of whole microseconds since the Unix epoch in UTC.

-- One rule, made from the answer a user gave in a task. A `task` rule
-- answers in `task_id` alone. A `repository` rule answers in every task of
-- `daemon_id` and `repository` that `user_id` created. The daemon and the
-- repository are copied from the task when the rule is stored, so a
-- repository rule is found without a join. `target` is the JSON text of the
-- protocol's rule target. A revoked rule is deleted, and its events stay in
-- the audit log under its id.
CREATE TABLE approval_rules (
    id TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL CHECK (tenant <> ''),
    task_id TEXT NOT NULL REFERENCES tasks (id),
    daemon_id TEXT NOT NULL REFERENCES daemons (id),
    repository TEXT NOT NULL CHECK (repository <> ''),
    user_id TEXT NOT NULL REFERENCES users (id),
    scope TEXT NOT NULL CHECK (scope IN ('task', 'repository')),
    target TEXT NOT NULL CHECK (target <> ''),
    effect TEXT NOT NULL CHECK (effect IN ('allow', 'reject')),
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX approval_rules_by_tenant ON approval_rules (tenant, id);

CREATE INDEX approval_rules_by_task ON approval_rules (task_id);

CREATE INDEX approval_rules_by_repository ON approval_rules (daemon_id, repository, user_id);

-- The events of a rule's life, and the rule as their subject. An answer a
-- rule gave is an approval event whose actor is the rule, as before.
INSERT INTO audit_actions (name) VALUES
    ('rule_created'),
    ('rule_revoked');

INSERT INTO audit_subject_kinds (name) VALUES
    ('rule');
