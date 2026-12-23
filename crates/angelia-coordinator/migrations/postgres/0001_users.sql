-- Users under ADR 0011 and ADR 0035, the Postgres twin of
-- `migrations/sqlite/0001_users.sql`. The coordinator generates `id`, a
-- UUIDv7, and other tables refer to a user by it. The pair (issuer, subject)
-- is the identity a login presents, and it is unique.
--
-- Both identity columns use the `C` collation, which compares bytes, so
-- listing users sorts them as SQLite's BINARY collation does. The database
-- default is often a locale collation that orders case and accents
-- differently. With the collation on the columns, the unique index on the
-- pair is in byte order too and can serve that listing.
CREATE TABLE users (
    id uuid PRIMARY KEY,
    issuer text COLLATE "C" NOT NULL CHECK (issuer <> ''),
    subject text COLLATE "C" NOT NULL CHECK (subject <> ''),
    display_name text,
    UNIQUE (issuer, subject)
);
