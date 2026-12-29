-- Why the last landing of a task stopped under ADR 0085, the Postgres twin
-- of `migrations/sqlite/0011_landing_stopped.sql`.
ALTER TABLE tasks
    ADD COLUMN landing_stop_code text CHECK (landing_stop_code <> ''),
    ADD COLUMN landing_stop_message text CHECK (landing_stop_message <> ''),
    ADD CONSTRAINT tasks_landing_stop_whole CHECK (
        (landing_stop_code IS NULL) = (landing_stop_message IS NULL)
    );
