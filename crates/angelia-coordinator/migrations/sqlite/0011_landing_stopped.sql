-- Why the last landing of a task stopped, under ADR 0085. The daemon
-- reports a stable code and a message, and the coordinator keeps both on
-- the task until its next move to `landing`. The coordinator checks the
-- code against the set it knows when it reads the row.
ALTER TABLE tasks ADD COLUMN landing_stop_code TEXT
    CHECK (landing_stop_code <> '');
-- The code and the message are set and cleared together.
ALTER TABLE tasks ADD COLUMN landing_stop_message TEXT
    CHECK (landing_stop_message <> '')
    CHECK ((landing_stop_code IS NULL) = (landing_stop_message IS NULL));
