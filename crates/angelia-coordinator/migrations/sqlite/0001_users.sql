-- Users under ADR 0011 and ADR 0035. The coordinator generates `id`, a UUIDv7
-- in its hyphenated text form, and other tables refer to a user by it. The
-- pair (issuer, subject) is the identity a login presents, and it is unique,
-- so an OIDC user and the local owner are rows of the same shape.
--
-- WITHOUT ROWID still fits with a single text key. The table is one b-tree
-- keyed by `id` and the identity is one more, where a rowid table would add a
-- third for the primary key. A row stays well under the 200 bytes SQLite
-- recommends for a 4 KiB page.
CREATE TABLE users (
    id TEXT NOT NULL PRIMARY KEY,
    issuer TEXT NOT NULL CHECK (issuer <> ''),
    subject TEXT NOT NULL CHECK (subject <> ''),
    display_name TEXT,
    UNIQUE (issuer, subject)
) STRICT, WITHOUT ROWID;
