//! The Postgres backend, used when `database.url` is set, under ADR 0010 and
//! ADR 0042.
//!
//! The schema in `migrations/postgres/` mirrors the SQLite one, so both
//! backends store the same values. User ids are `uuid`, times are `bigint`
//! microseconds as ADR 0038 defines, and token digests are `bytea`. Every
//! query takes its parameters as `$n` placeholders.
//!
//! The coordinator connects only where `database.url` says, with the
//! password from `database.passwordFile` or the `database.password`
//! credential, which [`crate::config`] has already read. `sqlx` fills every
//! connection setting the URL leaves out from libpq's `PG*` environment
//! variables, so [`connect_options`] sets each of those fields from the URL
//! or the libpq default, and refuses the variables whose field no setter can
//! clear. TLS runs on rustls with the aws-lc-rs provider of ADR 0034, and
//! `sslmode` in the URL chooses how much of the server certificate is
//! checked.

use std::time::Duration;

use async_trait::async_trait;
use secrecy::{ExposeSecret as _, SecretString};
use sqlx::ConnectOptions as _;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use url::Url;
use uuid::Uuid;

use super::{
    Identity, Storage, StorageError, User, UserId, UserRow, user_from_row, user_insert_error,
};

// The audit log on Postgres, under ADR 0038.
mod audit;
// `AuthStorage` for this backend, under ADR 0039.
mod auth;
// `DaemonStorage` for this backend, under ADR 0045.
mod daemon;
// `PasskeyStorage` for this backend, under ADR 0050.
mod passkey;
// `TaskStorage` for this backend, under ADR 0054.
mod task;
// `RuleStorage` for this backend, under ADR 0081.
mod rule;

/// The Postgres migrations, embedded at compile time from `migrations/postgres/`.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations/postgres");

/// How long opening the pool waits for its first connection. A refused
/// connection is retried until then, so a coordinator that starts beside its
/// database waits for it instead of failing at once.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The columns every user query selects, in the order of [`UserRow`].
const USER_COLUMNS: &str = "users.id, users.issuer, users.subject, users.display_name";

#[derive(Debug, Clone)]
pub struct PostgresStorage {
    pool: PgPool,
}

/// The `PG*` variables that `sqlx` reads into a field that no setter can
/// clear, so the coordinator refuses to connect while one is set.
const REFUSED_VARIABLES: [&str; 5] = [
    "PGHOSTADDR",
    "PGSSLROOTCERT",
    "PGSSLCERT",
    "PGSSLKEY",
    "PGOPTIONS",
];

/// The `application_name` the coordinator reports when the URL names none.
const APPLICATION_NAME: &str = "angelia-coordinator";

/// The connection options for `url` with `password`, taking nothing from
/// the environment. `is_set` says whether an environment variable is set.
///
/// `sqlx` starts every set of options from the `PG*` variables and lets the
/// URL override them. The URL must therefore name the host, the user and the
/// database, and the port, `sslmode` and `application_name` are set here
/// from the URL or from libpq's defaults. The password is always set, an
/// empty one when none is configured, which `sqlx` also sends when a server
/// asks and none is set, so `PGPASSWORD`, `PGPASSFILE` and `~/.pgpass` are
/// never read.
fn connect_options(
    url: &Url,
    password: Option<&SecretString>,
    is_set: impl Fn(&str) -> bool,
) -> Result<PgConnectOptions, StorageError> {
    if let Some(variable) = REFUSED_VARIABLES.into_iter().find(|name| is_set(name)) {
        return Err(StorageError::PostgresEnvironment(variable));
    }

    let invalid = |source| StorageError::OpenPostgres {
        url: url.to_string(),
        source,
    };
    let options = PgConnectOptions::from_url(url).map_err(invalid)?;

    // `sqlx` applies the query parameters in order after the rest of the
    // URL, so the last one of a name wins.
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let param = |names: &[&str]| {
        pairs
            .iter()
            .rev()
            .find(|(key, _)| names.contains(&key.as_str()))
            .map(|(_, value)| value.as_str())
    };

    let names_host =
        url.host_str().is_some_and(|host| !host.is_empty()) || param(&["host"]).is_some();
    let names_user = !url.username().is_empty() || param(&["user"]).is_some();
    let names_database =
        !url.path().trim_start_matches('/').is_empty() || param(&["dbname"]).is_some();
    for (named, part) in [
        (names_host, "a host, or a socket directory in `host`"),
        (names_user, "a user"),
        (names_database, "a database"),
    ] {
        if !named {
            return Err(StorageError::PostgresUrl(part));
        }
    }

    let port = match param(&["port"]) {
        Some(port) => port
            .parse()
            .map_err(|error| invalid(sqlx::Error::config(error)))?,
        None => url.port().unwrap_or(5432),
    };
    let ssl_mode = match param(&["sslmode", "ssl-mode"]) {
        Some(mode) => mode.parse().map_err(invalid)?,
        None => PgSslMode::Prefer,
    };
    let application_name = param(&["application_name"]).unwrap_or(APPLICATION_NAME);

    Ok(options
        .port(port)
        .ssl_mode(ssl_mode)
        .application_name(application_name)
        .password(password.map_or("", |password| password.expose_secret())))
}

impl PostgresStorage {
    /// Connects to the database `url` names and applies any migration not
    /// yet applied. The migrator holds a Postgres advisory lock while it
    /// runs, so replicas that start together apply each migration once.
    pub async fn open(url: &Url, password: Option<&SecretString>) -> Result<Self, StorageError> {
        let options = connect_options(url, password, |name| std::env::var_os(name).is_some())?;
        let pool = PgPoolOptions::new()
            .acquire_timeout(CONNECT_TIMEOUT)
            .connect_with(options)
            .await
            .map_err(|source| StorageError::OpenPostgres {
                url: url.to_string(),
                source,
            })?;

        // Text is compared byte by byte as UTF-8 under ADR 0035, which holds
        // only when the database stores UTF-8.
        let encoding: String = sqlx::query_scalar("SHOW server_encoding")
            .fetch_one(&pool)
            .await?;
        if encoding != "UTF8" {
            pool.close().await;
            return Err(StorageError::PostgresEncoding(encoding));
        }

        MIGRATOR.run(&pool).await?;
        tracing::info!(%url, "opened Postgres storage and applied migrations");
        Ok(Self { pool })
    }
}

#[async_trait]
impl Storage for PostgresStorage {
    async fn create_user(
        &self,
        identity: &Identity,
        display_name: Option<&str>,
    ) -> Result<User, StorageError> {
        let id = UserId::generate();
        insert_user(&self.pool, id.as_uuid(), identity, display_name).await?;
        Ok(User {
            id,
            identity: identity.clone(),
            display_name: display_name.map(str::to_owned),
        })
    }

    async fn user(&self, id: UserId) -> Result<Option<User>, StorageError> {
        let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE id = $1");
        let row = sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql))
            .bind(id.as_uuid())
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(user_from_row))
    }

    async fn user_by_identity(&self, identity: &Identity) -> Result<Option<User>, StorageError> {
        let sql = format!("SELECT {USER_COLUMNS} FROM users WHERE issuer = $1 AND subject = $2");
        let row = sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql))
            .bind(&identity.issuer)
            .bind(&identity.subject)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(user_from_row))
    }

    async fn users(&self) -> Result<Vec<User>, StorageError> {
        // Both columns use the `C` collation, so this is byte order.
        let sql = format!("SELECT {USER_COLUMNS} FROM users ORDER BY issuer, subject");
        let rows = sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(user_from_row).collect())
    }

    async fn close(&self) {
        self.pool.close().await;
    }
}

/// Inserts a user inside `executor`, shared by `create_user` and the bootstrap.
async fn insert_user<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    id: Uuid,
    identity: &Identity,
    display_name: Option<&str>,
) -> Result<(), StorageError> {
    sqlx::query("INSERT INTO users (id, issuer, subject, display_name) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .bind(display_name)
        .execute(executor)
        .await
        .map_err(|error| user_insert_error(error, identity))?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    //! The Postgres cases need a server, so each one is ignored unless the
    //! run asks for ignored tests. `just crates::test-postgres` and the
    //! `coordinator-postgres` flake check start one through services-flake
    //! and set [`URL_VARIABLE`] to a superuser connection on it.

    use secrecy::SecretString;
    use sqlx::Connection as _;
    use sqlx::postgres::PgConnection;

    use super::*;
    use crate::config::{Config, DatabaseSettings, Environment, Settings};
    use crate::storage::conformance::{Fixture, storage_tests};
    use crate::test_support::TempDir;

    /// Names a superuser connection to the server the tests create databases on.
    pub(crate) const URL_VARIABLE: &str = "ANGELIA_TEST_POSTGRES_URL";

    fn admin_url() -> Url {
        let url = std::env::var(URL_VARIABLE).unwrap_or_else(|_| {
            panic!(
                "{URL_VARIABLE} is unset. Run the Postgres tests with `just crates::test-postgres`"
            )
        });
        Url::parse(&url).unwrap_or_else(|error| panic!("{URL_VARIABLE} is not a URL: {error}"))
    }

    async fn admin() -> PgConnection {
        PgConnection::connect_with(&PgConnectOptions::from_url(&admin_url()).unwrap())
            .await
            .unwrap()
    }

    async fn execute(connection: &mut PgConnection, sql: String) {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(connection)
            .await
            .unwrap();
    }

    /// A fresh database on the test server, dropped with the fixture.
    pub(crate) struct PostgresFixture {
        database: String,
        url: Url,
    }

    impl PostgresFixture {
        pub(crate) async fn new() -> Self {
            // The generated name holds only lower-case letters, digits and
            // underscores, so it needs no quoting.
            let database = format!("angelia_test_{}", Uuid::now_v7().simple());
            let mut admin = admin().await;
            execute(&mut admin, format!("CREATE DATABASE {database}")).await;
            admin.close().await.unwrap();

            let mut url = admin_url();
            url.set_path(&database);
            Self { database, url }
        }

        pub(crate) fn url(&self) -> &Url {
            &self.url
        }

        pub(crate) fn database(&self) -> &str {
            &self.database
        }
    }

    impl Fixture for PostgresFixture {
        type Backend = PostgresStorage;

        async fn open(&self) -> PostgresStorage {
            PostgresStorage::open(&self.url, None).await.unwrap()
        }
    }

    impl Drop for PostgresFixture {
        fn drop(&mut self) {
            // Drop runs outside any async context, so a thread of its own
            // drives the statement. `FORCE` ends a connection a failed case
            // left open.
            let database = std::mem::take(&mut self.database);
            let dropped = std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async {
                        let mut admin = admin().await;
                        execute(
                            &mut admin,
                            format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
                        )
                        .await;
                        admin.close().await.unwrap();
                    });
            })
            .join();
            if dropped.is_err() && !std::thread::panicking() {
                panic!("cannot drop a test database");
            }
        }
    }

    async fn fixture() -> PostgresFixture {
        PostgresFixture::new().await
    }

    fn unset(_: &str) -> bool {
        false
    }

    #[test]
    fn the_url_names_every_setting() {
        let url =
            Url::parse("postgres:///angelia?user=angelia&host=/run/postgresql&sslmode=verify-full")
                .unwrap();
        let options = connect_options(&url, None, unset).unwrap();
        assert_eq!(
            options.get_socket().map(|path| path.as_path()),
            Some(std::path::Path::new("/run/postgresql"))
        );
        assert_eq!(options.get_username(), "angelia");
        assert_eq!(options.get_database(), Some("angelia"));
        assert_eq!(options.get_port(), 5432);
        assert!(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull));
        assert_eq!(options.get_application_name(), Some(APPLICATION_NAME));

        let url = Url::parse(
            "postgres://angelia@db.internal:6543/angelia?sslmode=require&application_name=ops",
        )
        .unwrap();
        let options = connect_options(&url, None, unset).unwrap();
        assert_eq!(options.get_host(), "db.internal");
        assert_eq!(options.get_port(), 6543);
        assert!(matches!(options.get_ssl_mode(), PgSslMode::Require));
        assert_eq!(options.get_application_name(), Some("ops"));
    }

    #[test]
    fn the_url_must_name_the_host_user_and_database() {
        for (url, part) in [
            ("postgres:///angelia?user=angelia", "a host"),
            ("postgres://db.internal/angelia", "a user"),
            ("postgres://angelia@db.internal", "a database"),
            ("postgres://angelia@db.internal/", "a database"),
        ] {
            let error = connect_options(&Url::parse(url).unwrap(), None, unset).unwrap_err();
            assert!(
                matches!(error, StorageError::PostgresUrl(named) if named.starts_with(part)),
                "{url}: {error}"
            );
        }
    }

    // A case that needs `PG*` variables runs this test binary again with
    // them set, so the variables never touch this process's environment.
    const CHILD_URL: &str = "ANGELIA_TEST_CHILD_URL";
    const CHILD_PASSWORD: &str = "ANGELIA_TEST_CHILD_PASSWORD";
    const CHILD_EXPECT: &str = "ANGELIA_TEST_CHILD_EXPECT";

    /// Opens the backend as the parent case asks and checks the outcome.
    /// Without [`CHILD_URL`] it does nothing, so a run of every ignored test
    /// passes it.
    #[tokio::test]
    #[ignore = "a helper that the libpq variable cases run in a child process"]
    async fn libpq_variables_child() {
        let Ok(url) = std::env::var(CHILD_URL) else {
            return;
        };
        let url = Url::parse(&url).unwrap();
        let password = std::env::var(CHILD_PASSWORD).ok().map(SecretString::from);
        let expect = std::env::var(CHILD_EXPECT).unwrap();

        match (
            expect.split_once(':'),
            PostgresStorage::open(&url, password.as_ref()).await,
        ) {
            (None, Ok(storage)) if expect == "connect" => {
                storage
                    .create_user(&Identity::local("child"), None)
                    .await
                    .unwrap();
                let name: String = sqlx::query_scalar("SHOW application_name")
                    .fetch_one(&storage.pool)
                    .await
                    .unwrap();
                assert_eq!(name, APPLICATION_NAME);
                storage.close().await;
            }
            (None, Err(StorageError::OpenPostgres { .. })) if expect == "fail" => {}
            (Some(("refuse", variable)), Err(error)) => {
                assert!(
                    matches!(error, StorageError::PostgresEnvironment(named) if named == variable),
                    "{error}"
                );
                assert!(
                    error.to_string().contains("only from `database.url`"),
                    "{error}"
                );
            }
            (_, Ok(_)) => panic!("expected {expect}, and the backend opened"),
            (_, Err(error)) => panic!("expected {expect}: {error}"),
        }
    }

    /// Runs [`libpq_variables_child`] with `variables` set and fails unless it passes.
    fn run_child(url: &Url, password: Option<&str>, expect: &str, variables: &[(&str, &str)]) {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "storage::postgres::tests::libpq_variables_child",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_URL, url.as_str())
            .env(CHILD_EXPECT, expect)
            .envs(variables.iter().copied());
        if let Some(password) = password {
            command.env(CHILD_PASSWORD, password);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{expect} with {variables:?}\n{stdout}\n{stderr}"
        );
    }

    /// Needs no server, since the backend refuses before it connects.
    #[test]
    fn libpq_variables_without_a_setter_are_refused() {
        let url = Url::parse("postgres://angelia@db.internal/angelia").unwrap();
        for variable in REFUSED_VARIABLES {
            run_child(
                &url,
                None,
                &format!("refuse:{variable}"),
                &[(variable, "/nonexistent")],
            );
        }
    }

    storage_tests!(fixture, #[ignore = "needs Postgres, run `just crates::test-postgres`"]);

    /// The conformance case for byte order only means something on a server
    /// whose default collation is not byte order, which the test server's
    /// ICU collation provides.
    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn the_test_server_does_not_sort_in_byte_order_by_default() {
        let fixture = fixture().await;
        let storage = fixture.open().await;
        let byte_order: bool = sqlx::query_scalar("SELECT 'Zed' < 'zed'")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert!(!byte_order, "the default collation sorts in byte order");
        storage.close().await;
    }

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn reopening_applies_no_migration_twice() {
        let fixture = fixture().await;
        fixture.open().await.close().await;

        let storage = fixture.open().await;
        let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
        storage.close().await;
    }

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn user_ids_are_stored_as_uuid() {
        let fixture = fixture().await;
        let storage = fixture.open().await;
        let user = storage
            .create_user(&Identity::local("owner"), None)
            .await
            .unwrap();

        let (kind, stored): (String, Uuid) =
            sqlx::query_as("SELECT pg_typeof(id)::text, id FROM users")
                .fetch_one(&storage.pool)
                .await
                .unwrap();
        assert_eq!(kind, "uuid");
        assert_eq!(stored, user.id.as_uuid());
        storage.close().await;
    }

    /// A role that logs in with a password and owns the fixture's database.
    async fn password_role(fixture: &PostgresFixture, password: &str) -> String {
        let role = format!("{}_owner", fixture.database());
        let mut admin = admin().await;
        execute(
            &mut admin,
            format!("CREATE ROLE {role} LOGIN PASSWORD '{password}'"),
        )
        .await;
        execute(
            &mut admin,
            format!("ALTER DATABASE {} OWNER TO {role}", fixture.database()),
        )
        .await;
        admin.close().await.unwrap();
        role
    }

    /// The configuration a coordinator would load with `database.url` and
    /// `database.passwordFile` set.
    fn config(url: &Url, password_file: Option<std::path::PathBuf>) -> Config {
        let settings = Settings {
            database: DatabaseSettings {
                url: Some(url.to_string()),
                password_file,
            },
            ..Settings::default()
        };
        Config::resolve(settings, &Environment::default()).unwrap()
    }

    /// The test server asks every role but the superuser for a password, so
    /// this case shows that the coordinator sends the one in
    /// `database.passwordFile` and nothing else.
    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn open_sends_the_password_from_the_password_file() {
        let fixture = fixture().await;
        let password = "correct horse battery staple";
        let role = password_role(&fixture, password).await;
        let mut url = fixture.url().clone();
        url.set_username(&role).unwrap();
        let dir = TempDir::new();

        let right = dir.write("right", &format!("{password}\n"));
        let storage = crate::storage::open(&config(&url, Some(right)).database)
            .await
            .unwrap();
        assert_eq!(storage.users().await.unwrap(), Vec::new());
        storage.close().await;

        let wrong = dir.write("wrong", "wrong horse battery staple\n");
        for password_file in [Some(wrong), None] {
            let error = crate::storage::open(&config(&url, password_file.clone()).database)
                .await
                .err()
                .unwrap_or_else(|| panic!("{password_file:?} opened the database"));
            assert!(
                matches!(error, StorageError::OpenPostgres { .. }),
                "{password_file:?}: {error}"
            );
            assert!(!error.to_string().contains("horse"), "{error}");
        }

        // The role owns objects inside the database, so the database goes first.
        drop(fixture);
        let mut admin = admin().await;
        execute(&mut admin, format!("DROP ROLE {role}")).await;
        admin.close().await.unwrap();
    }

    /// Every variable points somewhere wrong. Any of them taking effect would
    /// fail the connection or land the user in another database.
    const WRONG_LIBPQ_VARIABLES: [(&str, &str); 8] = [
        ("PGHOST", "/nonexistent/socket"),
        ("PGPORT", "1"),
        ("PGUSER", "angelia_wrong_user"),
        ("PGDATABASE", "angelia_wrong_database"),
        ("PGPASSWORD", "wrong horse battery staple"),
        ("PGPASSFILE", "/nonexistent/pgpass"),
        ("PGSSLMODE", "verify-full"),
        ("PGAPPNAME", "angelia-wrong-application"),
    ];

    #[tokio::test]
    #[ignore = "needs Postgres, run `just crates::test-postgres`"]
    async fn libpq_variables_do_not_change_where_the_backend_connects() {
        let fixture = fixture().await;
        let password = "correct horse battery staple";
        let role = password_role(&fixture, password).await;
        let mut url = fixture.url().clone();
        url.set_username(&role).unwrap();

        run_child(&url, Some(password), "connect", &WRONG_LIBPQ_VARIABLES);
        // The right password in `PGPASSWORD` does not stand in for a configured one.
        run_child(&url, None, "fail", &[("PGPASSWORD", password)]);

        let storage = fixture.open().await;
        let identities: Vec<Identity> = storage
            .users()
            .await
            .unwrap()
            .into_iter()
            .map(|user| user.identity)
            .collect();
        assert_eq!(identities, vec![Identity::local("child")]);
        storage.close().await;

        drop(fixture);
        let mut admin = admin().await;
        execute(&mut admin, format!("DROP ROLE {role}")).await;
        admin.close().await.unwrap();
    }
}
