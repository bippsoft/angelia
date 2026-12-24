-- Tasks and their lifecycle under ADR 0054. Times follow ADR 0038 as an
-- INTEGER of whole microseconds since the Unix epoch in UTC.

-- The task states are a closed set in a lookup table, as ADR 0038 does for
-- audit actions, so a later state costs one INSERT and no table rebuild.
-- Which state may follow which is checked by the coordinator while it holds
-- the task's row.
CREATE TABLE task_states (
    name TEXT NOT NULL PRIMARY KEY CHECK (name <> '')
) STRICT, WITHOUT ROWID;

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

-- One task, which belongs to the tenant of its daemon. `revision` is 1 at
-- creation and grows by one with each change. Repository and workspace
-- paths can make a row longer than SQLite advises for `WITHOUT ROWID`, so
-- the table keeps its rowid.
CREATE TABLE tasks (
    id TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL CHECK (tenant <> ''),
    daemon_id TEXT NOT NULL REFERENCES daemons (id),
    repository TEXT NOT NULL CHECK (repository <> ''),
    agent TEXT NOT NULL CHECK (agent <> ''),
    workspace TEXT CHECK (workspace <> ''),
    state TEXT NOT NULL REFERENCES task_states (name),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    created_by TEXT NOT NULL REFERENCES users (id),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL CHECK (updated_at >= created_at)
) STRICT;

CREATE INDEX tasks_by_tenant ON tasks (tenant, id);

CREATE INDEX tasks_by_daemon ON tasks (daemon_id);
