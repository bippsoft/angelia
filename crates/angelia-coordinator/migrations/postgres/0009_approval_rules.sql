-- The approval rules of ADR 0019 under ADR 0081, the Postgres twin of
-- `migrations/sqlite/0009_approval_rules.sql`. Times are a `bigint` of
-- whole microseconds since the Unix epoch in UTC.

-- One rule, with the columns and checks of the SQLite table. The rule id is
-- text, since the audit log stores it as text in `actor_rule_id`.
CREATE TABLE approval_rules (
    id text PRIMARY KEY,
    tenant text NOT NULL CHECK (tenant <> ''),
    task_id uuid NOT NULL REFERENCES tasks (id),
    daemon_id uuid NOT NULL REFERENCES daemons (id),
    repository text NOT NULL CHECK (repository <> ''),
    user_id uuid NOT NULL REFERENCES users (id),
    scope text NOT NULL CHECK (scope IN ('task', 'repository')),
    target text NOT NULL CHECK (target <> ''),
    effect text NOT NULL CHECK (effect IN ('allow', 'reject')),
    created_at bigint NOT NULL
);

CREATE INDEX approval_rules_by_tenant ON approval_rules (tenant, id);

CREATE INDEX approval_rules_by_task ON approval_rules (task_id);

CREATE INDEX approval_rules_by_repository ON approval_rules (daemon_id, repository, user_id);

-- The events of a rule's life, and the rule as their subject.
INSERT INTO audit_actions (name) VALUES
    ('rule_created'),
    ('rule_revoked');

INSERT INTO audit_subject_kinds (name) VALUES
    ('rule');
