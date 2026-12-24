-- Tasks and their lifecycle under ADR 0054, the Postgres twin of
-- `migrations/sqlite/0006_tasks.sql`. Times are a `bigint` of whole
-- microseconds since the Unix epoch in UTC.

-- The task states, a closed set in a lookup table as on SQLite.
CREATE TABLE task_states (
    name text PRIMARY KEY CHECK (name <> '')
);

INSERT INTO task_states (name) VALUES
    ('created'),
    ('preparing'),
    ('running'),
    ('waiting'),
    ('review'),
    ('landing'),
    ('landed'),
    ('failed'),
    ('archived');

-- One task, which belongs to the tenant of its daemon. An update locks the
-- row with SELECT ... FOR UPDATE before it checks the transition.
CREATE TABLE tasks (
    id uuid PRIMARY KEY,
    tenant text NOT NULL CHECK (tenant <> ''),
    daemon_id uuid NOT NULL REFERENCES daemons (id),
    repository text NOT NULL CHECK (repository <> ''),
    agent text NOT NULL CHECK (agent <> ''),
    workspace text CHECK (workspace <> ''),
    state text NOT NULL REFERENCES task_states (name),
    revision bigint NOT NULL CHECK (revision >= 1),
    created_by uuid NOT NULL REFERENCES users (id),
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL CHECK (updated_at >= created_at)
);

CREATE INDEX tasks_by_tenant ON tasks (tenant, id);

CREATE INDEX tasks_by_daemon ON tasks (daemon_id);
