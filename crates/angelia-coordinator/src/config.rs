//! Coordinator configuration, read from a TOML file and `ANGELIA_COORDINATOR_*`
//! environment variables, with secrets resolved through [`crate::secret`].
//!
//! Precedence runs from built-in defaults, to the environment the service
//! manager provides (`STATE_DIRECTORY`, `ANGELIA_WEB_DIR`), to the file, to
//! `ANGELIA_COORDINATOR_*` overrides. Keys use the camelCase names of the
//! module options, so `database.passwordFile` in TOML is
//! `ANGELIA_COORDINATOR_DATABASE__PASSWORD_FILE` in the environment.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use figment::providers::{Format, Toml};
use figment::value::{Dict, Map, Value};
use figment::{Figment, Metadata, Profile, Provider};
use secrecy::{SecretSlice, SecretString};
use serde::{Deserialize, Deserializer};
use url::Url;

use crate::secret::{self, REDACTED, Resolved, SecretError, SecretLoader, SecretSpec};
use crate::server::client_address::{InvalidProxy, TrustedProxies};

/// Prefix of every environment variable that overrides a configuration key.
pub const ENV_PREFIX: &str = "ANGELIA_COORDINATOR_";

/// State directory used when neither the configuration nor `STATE_DIRECTORY` names one.
pub const DEFAULT_STATE_DIR: &str = "/var/lib/angelia-coordinator";

/// Address the coordinator listens on when the configuration names none.
pub const DEFAULT_LISTEN_ADDRESS: &str = "127.0.0.1:8470";

/// Filter directive used when `log.filter` is unset.
pub const DEFAULT_LOG_FILTER: &str = "info";

const ENV_METADATA_NAME: &str = "environment variable";

/// A snapshot of the process environment, so loading can be tested without changing process-wide state.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    vars: BTreeMap<String, OsString>,
}

impl Environment {
    pub fn from_process() -> Self {
        Self::from_pairs(
            std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value))),
        )
    }

    pub fn from_pairs<K: Into<String>, V: Into<OsString>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self {
            vars: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }

    /// Returns a variable, treating an empty value as unset.
    fn get(&self, name: &str) -> Option<&OsString> {
        self.vars.get(name).filter(|value| !value.is_empty())
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        self.get(name).map(PathBuf::from)
    }

    /// The first entry of systemd's `STATE_DIRECTORY`, which is colon-separated
    /// when a unit names several state directories.
    fn state_directory(&self) -> Option<PathBuf> {
        let value = self.get("STATE_DIRECTORY")?;
        let first = match value.to_str() {
            Some(text) => text.split(':').next().unwrap_or_default().into(),
            None => value.clone(),
        };
        (!first.is_empty()).then(|| PathBuf::from(first))
    }
}

/// The configuration as written, before defaults and secrets are resolved.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Settings {
    pub state_dir: Option<PathBuf>,
    pub listen_address: Option<SocketAddr>,
    pub web_dir: Option<PathBuf>,
    pub bootstrap_token_file: Option<PathBuf>,
    /// Addresses and CIDR ranges of reverse proxies whose forwarded client
    /// address is believed. An environment variable gives them comma-separated.
    #[serde(deserialize_with = "list_or_commas")]
    pub trusted_proxies: Vec<String>,
    pub database: DatabaseSettings,
    pub tls: TlsSettings,
    pub otlp: OtlpSettings,
    pub log: LogSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct DatabaseSettings {
    pub url: Option<String>,
    pub password_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct TlsSettings {
    pub certificate: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct OtlpSettings {
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct LogSettings {
    pub filter: Option<String>,
    pub format: Option<LogFormat>,
}

/// A TOML list, or one string of comma-separated entries as an environment
/// variable carries it.
fn list_or_commas<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entries {
        List(Vec<String>),
        Text(String),
    }
    Ok(match Entries::deserialize(deserializer)? {
        Entries::List(list) => list,
        Entries::Text(text) => text
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect(),
    })
}

/// Output format of the log layer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

/// The effective configuration, with defaults applied and secrets read.
#[derive(Debug)]
pub struct Config {
    pub state_dir: PathBuf,
    pub listen_address: SocketAddr,
    /// Reverse proxies whose forwarded client address is believed. None by default.
    pub trusted_proxies: TrustedProxies,
    pub web_dir: Option<PathBuf>,
    pub database: Database,
    pub tls: Option<Tls>,
    pub bootstrap_token: Option<Resolved<SecretString>>,
    /// Base URL of the OTLP/HTTP collector. Export is off when this is `None`.
    pub otlp_endpoint: Option<Url>,
    pub log: LogConfig,
}

/// The storage backend chosen under ADR 0010.
#[derive(Debug)]
pub enum Database {
    Sqlite {
        path: PathBuf,
    },
    Postgres {
        url: Url,
        password: Option<Resolved<SecretString>>,
    },
}

#[derive(Debug)]
pub struct Tls {
    pub certificate: PathBuf,
    pub key: Resolved<SecretSlice<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogConfig {
    pub filter: String,
    pub format: LogFormat,
}

/// Errors from loading the configuration. None of them carries a secret value.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(#[from] Box<figment::Error>),

    #[error(
        "`{name}` holds a secret and cannot be set as a literal value (set in {origin}). Set `{file_option}` to the path of a file holding it, or pass it as the systemd credential `{name}`"
    )]
    LiteralSecret {
        name: &'static str,
        file_option: &'static str,
        origin: String,
    },

    #[error(transparent)]
    Secret(#[from] SecretError),

    #[error(transparent)]
    TrustedProxy(#[from] InvalidProxy),

    #[error("environment variable `{name}` is not valid UTF-8")]
    EnvNotUnicode { name: String },

    #[error("`{option}` must be an absolute path")]
    RelativePath { option: &'static str },

    #[error("`{option}` is not a valid URL: {source}")]
    InvalidUrl {
        option: &'static str,
        #[source]
        source: url::ParseError,
    },

    #[error(
        "`database.url` must use the postgres:// or postgresql:// scheme. Leave it unset to use SQLite in the state directory"
    )]
    DatabaseScheme,

    #[error(
        "`database.url` contains a password. Remove it and set `database.passwordFile`, or pass the systemd credential `database.password`"
    )]
    PasswordInDatabaseUrl,

    #[error(
        "`database.passwordFile` is set but `database.url` is unset, so SQLite is used and the password would be ignored"
    )]
    PasswordWithoutPostgres,

    #[error(
        "`otlp.endpoint` must use the http:// or https:// scheme, since the exporter speaks OTLP over HTTP"
    )]
    OtlpScheme,

    #[error("`otlp.endpoint` must not contain credentials")]
    CredentialsInOtlpEndpoint,

    #[error(
        "`tls.certificate` is set but no TLS key was found. Set `tls.keyFile` or pass the systemd credential `tls.key`"
    )]
    TlsKeyWithoutCertificate,

    #[error("a TLS key was found but `tls.certificate` is unset")]
    TlsCertificateMissing,
}

impl Config {
    /// Loads the configuration from an optional TOML file and the environment, then reads every secret.
    pub fn load(path: Option<&Path>, env: &Environment) -> Result<Self, ConfigError> {
        let mut figment = Figment::new();
        if let Some(path) = path {
            figment = figment.merge(Toml::file_exact(path));
        }
        let figment = figment.merge(EnvOverrides::new(env)?);

        reject_literal_secrets(&figment)?;
        let settings: Settings = figment.extract().map_err(Box::new)?;
        Self::resolve(settings, env)
    }

    /// Applies defaults and the service manager's environment, validates, and reads secrets.
    pub fn resolve(settings: Settings, env: &Environment) -> Result<Self, ConfigError> {
        let state_dir = settings
            .state_dir
            .or_else(|| env.state_directory())
            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR));
        require_absolute("stateDir", &state_dir)?;

        let web_dir = settings.web_dir.or_else(|| env.path("ANGELIA_WEB_DIR"));
        if let Some(web_dir) = &web_dir {
            require_absolute("webDir", web_dir)?;
        }

        let listen_address = settings.listen_address.unwrap_or_else(|| {
            DEFAULT_LISTEN_ADDRESS
                .parse()
                .expect("the default listen address parses")
        });

        let trusted_proxies = TrustedProxies::parse(&settings.trusted_proxies)?;

        let loader = SecretLoader::new(env.path("CREDENTIALS_DIRECTORY"));

        let database = match settings.database.url {
            None => {
                if settings.database.password_file.is_some() {
                    return Err(ConfigError::PasswordWithoutPostgres);
                }
                Database::Sqlite {
                    path: state_dir.join("coordinator.db"),
                }
            }
            Some(url) => {
                let url = parse_url("database.url", &url)?;
                if !matches!(url.scheme(), "postgres" | "postgresql") {
                    return Err(ConfigError::DatabaseScheme);
                }
                if url.password().is_some() || url.query_pairs().any(|(key, _)| key == "password") {
                    return Err(ConfigError::PasswordInDatabaseUrl);
                }
                let password = loader.load_string(
                    &secret::DATABASE_PASSWORD,
                    settings.database.password_file.as_deref(),
                )?;
                Database::Postgres { url, password }
            }
        };

        let key = loader.load_bytes(&secret::TLS_KEY, settings.tls.key_file.as_deref())?;
        let tls = match (settings.tls.certificate, key) {
            (None, None) => None,
            (Some(certificate), Some(key)) => {
                require_absolute("tls.certificate", &certificate)?;
                Some(Tls { certificate, key })
            }
            (Some(_), None) => return Err(ConfigError::TlsKeyWithoutCertificate),
            (None, Some(_)) => return Err(ConfigError::TlsCertificateMissing),
        };

        let bootstrap_token = loader.load_string(
            &secret::BOOTSTRAP_TOKEN,
            settings.bootstrap_token_file.as_deref(),
        )?;

        let otlp_endpoint = match settings.otlp.endpoint {
            None => None,
            Some(endpoint) => {
                let url = parse_url("otlp.endpoint", &endpoint)?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(ConfigError::OtlpScheme);
                }
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(ConfigError::CredentialsInOtlpEndpoint);
                }
                Some(url)
            }
        };

        let log = LogConfig {
            filter: settings
                .log
                .filter
                .unwrap_or_else(|| DEFAULT_LOG_FILTER.to_owned()),
            format: settings.log.format.unwrap_or_default(),
        };

        Ok(Self {
            state_dir,
            listen_address,
            trusted_proxies,
            web_dir,
            database,
            tls,
            bootstrap_token,
            otlp_endpoint,
            log,
        })
    }

    /// Each effective setting as a key and a printable value, with every secret redacted.
    pub fn effective_entries(&self) -> Vec<(&'static str, String)> {
        fn secret<T>(resolved: Option<&Resolved<T>>) -> String {
            match resolved {
                Some(resolved) => format!("{REDACTED} from {}", resolved.origin),
                None => "unset".to_owned(),
            }
        }

        let mut entries = vec![
            ("stateDir", self.state_dir.display().to_string()),
            ("listenAddress", self.listen_address.to_string()),
            ("trustedProxies", self.trusted_proxies.to_string()),
            (
                "webDir",
                self.web_dir
                    .as_ref()
                    .map_or_else(|| "unset".to_owned(), |dir| dir.display().to_string()),
            ),
        ];
        match &self.database {
            Database::Sqlite { path } => {
                entries.push(("database", format!("sqlite at {}", path.display())));
            }
            Database::Postgres { url, password } => {
                entries.push(("database", format!("postgres at {url}")));
                entries.push(("database.password", secret(password.as_ref())));
            }
        }
        match &self.tls {
            Some(tls) => {
                entries.push(("tls.certificate", tls.certificate.display().to_string()));
                entries.push(("tls.key", secret(Some(&tls.key))));
            }
            None => entries.push(("tls", "off".to_owned())),
        }
        entries.push(("bootstrapToken", secret(self.bootstrap_token.as_ref())));
        entries.push((
            "otlp.endpoint",
            self.otlp_endpoint
                .as_ref()
                .map_or_else(|| "unset, export off".to_owned(), Url::to_string),
        ));
        entries.push(("log.filter", self.log.filter.clone()));
        entries.push((
            "log.format",
            match self.log.format {
                LogFormat::Text => "text",
                LogFormat::Json => "json",
            }
            .to_owned(),
        ));
        entries
    }

    /// Logs the effective configuration as one event per setting.
    pub fn log_effective(&self) {
        for (option, value) in self.effective_entries() {
            tracing::info!(option, value = %value, "effective configuration");
        }
    }
}

fn require_absolute(option: &'static str, path: &Path) -> Result<(), ConfigError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(ConfigError::RelativePath { option })
    }
}

/// Parses a URL. The parse error never repeats the input, which may hold a password.
fn parse_url(option: &'static str, value: &str) -> Result<Url, ConfigError> {
    Url::parse(value).map_err(|source| ConfigError::InvalidUrl { option, source })
}

/// Fails when any secret is set as a literal value, naming where it was set.
fn reject_literal_secrets(figment: &Figment) -> Result<(), ConfigError> {
    for spec in secret::ALL {
        if figment.find_value(spec.name).is_ok() {
            return Err(literal_secret(figment, &spec));
        }
    }
    Ok(())
}

fn literal_secret(figment: &Figment, spec: &SecretSpec) -> ConfigError {
    let origin = match figment.find_metadata(spec.name) {
        Some(metadata) if metadata.name == ENV_METADATA_NAME => {
            let keys: Vec<&str> = spec.name.split('.').collect();
            format!(
                "{ENV_METADATA_NAME} {}",
                metadata.interpolate(&Profile::Default, &keys)
            )
        }
        Some(metadata) => match &metadata.source {
            Some(source) => format!("{} {source}", metadata.name),
            None => metadata.name.to_string(),
        },
        None => "the configuration".to_owned(),
    };
    ConfigError::LiteralSecret {
        name: spec.name,
        file_option: spec.file_option,
        origin,
    }
}

/// `ANGELIA_COORDINATOR_*` variables as a figment provider.
///
/// `__` separates nesting levels and each level is SCREAMING_SNAKE_CASE of a
/// camelCase key, so `ANGELIA_COORDINATOR_TLS__KEY_FILE` sets `tls.keyFile`.
struct EnvOverrides {
    values: Vec<(String, String)>,
}

impl EnvOverrides {
    fn new(env: &Environment) -> Result<Self, ConfigError> {
        let mut values = Vec::new();
        for (name, value) in &env.vars {
            let Some(rest) = name.strip_prefix(ENV_PREFIX) else {
                continue;
            };
            if value.is_empty() || rest.is_empty() {
                continue;
            }
            let value = value
                .to_str()
                .ok_or_else(|| ConfigError::EnvNotUnicode { name: name.clone() })?;
            let key = rest
                .split("__")
                .map(screaming_snake_to_camel)
                .collect::<Vec<_>>()
                .join(".");
            values.push((key, value.to_owned()));
        }
        Ok(Self { values })
    }
}

impl Provider for EnvOverrides {
    fn metadata(&self) -> Metadata {
        Metadata::named(ENV_METADATA_NAME).interpolater(|_, keys| {
            let levels: Vec<String> = keys
                .iter()
                .map(|key| camel_to_screaming_snake(key))
                .collect();
            format!("{ENV_PREFIX}{}", levels.join("__"))
        })
    }

    fn data(&self) -> Result<Map<Profile, Dict>, figment::Error> {
        let mut root = Dict::new();
        for (key, value) in &self.values {
            insert_path(&mut root, key, Value::from(value.clone()));
        }
        Ok(Profile::Default.collect(root))
    }
}

fn insert_path(dict: &mut Dict, key: &str, value: Value) {
    match key.split_once('.') {
        None => {
            dict.insert(key.to_owned(), value);
        }
        Some((head, rest)) => {
            let entry = dict
                .entry(head.to_owned())
                .or_insert_with(|| Value::from(Dict::new()));
            if let Value::Dict(_, inner) = entry {
                insert_path(inner, rest, value);
            } else {
                let mut inner = Dict::new();
                insert_path(&mut inner, rest, value);
                *entry = Value::from(inner);
            }
        }
    }
}

fn screaming_snake_to_camel(level: &str) -> String {
    let mut out = String::with_capacity(level.len());
    for (index, word) in level.split('_').filter(|word| !word.is_empty()).enumerate() {
        let lower = word.to_ascii_lowercase();
        if index == 0 {
            out.push_str(&lower);
        } else {
            let mut chars = lower.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.extend(chars);
            }
        }
    }
    out
}

fn camel_to_screaming_snake(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    for c in key.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use secrecy::ExposeSecret;

    use super::*;
    use crate::test_support::TempDir;

    fn env(pairs: &[(&str, &str)]) -> Environment {
        Environment::from_pairs(pairs.iter().map(|(k, v)| (*k, *v)))
    }

    fn load(toml: &str, pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let dir = TempDir::new();
        let path = dir.write("coordinator.toml", toml);
        Config::load(Some(&path), &env(pairs))
    }

    #[test]
    fn defaults_apply_without_a_file() {
        let config = Config::load(None, &Environment::default()).unwrap();

        assert_eq!(config.state_dir, Path::new(DEFAULT_STATE_DIR));
        assert_eq!(config.listen_address.to_string(), DEFAULT_LISTEN_ADDRESS);
        assert!(matches!(
            &config.database,
            Database::Sqlite { path } if path == &Path::new(DEFAULT_STATE_DIR).join("coordinator.db")
        ));
        assert!(config.tls.is_none());
        assert!(config.otlp_endpoint.is_none());
        assert!(config.web_dir.is_none());
        assert!(config.trusted_proxies.is_empty());
        assert_eq!(config.log.filter, DEFAULT_LOG_FILTER);
        assert_eq!(config.log.format, LogFormat::Text);
    }

    #[test]
    fn env_overrides_the_file_and_the_file_overrides_defaults() {
        let config = load(
            r#"
            listenAddress = "0.0.0.0:9000"
            stateDir = "/srv/angelia"
            [log]
            filter = "debug"
            "#,
            &[
                ("ANGELIA_COORDINATOR_LISTEN_ADDRESS", "[::1]:9100"),
                ("ANGELIA_COORDINATOR_LOG__FORMAT", "json"),
            ],
        )
        .unwrap();

        assert_eq!(config.listen_address.to_string(), "[::1]:9100");
        assert_eq!(config.state_dir, Path::new("/srv/angelia"));
        assert_eq!(config.log.filter, "debug");
        assert_eq!(config.log.format, LogFormat::Json);
    }

    #[test]
    fn state_directory_from_systemd_sits_below_file_and_env() {
        let systemd = [("STATE_DIRECTORY", "/var/lib/private/angelia:/var/lib/other")];

        let from_systemd = Config::load(None, &env(&systemd)).unwrap();
        assert_eq!(
            from_systemd.state_dir,
            Path::new("/var/lib/private/angelia")
        );

        let from_file = load(r#"stateDir = "/srv/file""#, &systemd).unwrap();
        assert_eq!(from_file.state_dir, Path::new("/srv/file"));

        let mut with_override = systemd.to_vec();
        with_override.push(("ANGELIA_COORDINATOR_STATE_DIR", "/srv/env"));
        let from_env = load(r#"stateDir = "/srv/file""#, &with_override).unwrap();
        assert_eq!(from_env.state_dir, Path::new("/srv/env"));
    }

    #[test]
    fn web_dir_defaults_to_angelia_web_dir() {
        let wrapper = [("ANGELIA_WEB_DIR", "/nix/store/abc-angelia-web")];

        let from_wrapper = Config::load(None, &env(&wrapper)).unwrap();
        assert_eq!(
            from_wrapper.web_dir.as_deref(),
            Some(Path::new("/nix/store/abc-angelia-web"))
        );

        let from_file = load(r#"webDir = "/srv/web""#, &wrapper).unwrap();
        assert_eq!(from_file.web_dir.as_deref(), Some(Path::new("/srv/web")));
    }

    #[test]
    fn trusted_proxies_come_from_a_list_or_a_comma_separated_variable() {
        let from_file = load(r#"trustedProxies = ["127.0.0.1", "10.0.0.0/8"]"#, &[]).unwrap();
        assert_eq!(
            from_file.trusted_proxies.to_string(),
            "127.0.0.1/32, 10.0.0.0/8"
        );

        let from_env = load(
            r#"trustedProxies = ["127.0.0.1"]"#,
            &[("ANGELIA_COORDINATOR_TRUSTED_PROXIES", "::1, fd00::/8,")],
        )
        .unwrap();
        assert_eq!(from_env.trusted_proxies.to_string(), "::1/128, fd00::/8");
        assert!(
            from_env
                .effective_entries()
                .contains(&("trustedProxies", "::1/128, fd00::/8".to_owned()))
        );

        let error = load(r#"trustedProxies = ["proxy.internal"]"#, &[]).unwrap_err();
        assert!(matches!(error, ConfigError::TrustedProxy(_)), "{error}");
        assert!(error.to_string().contains("`proxy.internal`"), "{error}");
        assert!(load("trustedProxies = 1", &[]).is_err());
    }

    #[test]
    fn database_url_selects_postgres_and_reads_the_password_file() {
        let dir = TempDir::new();
        let password = dir.write("db-password", "hunter2\n");
        let config = load(
            &format!(
                "[database]\nurl = \"postgres://angelia@db.internal/angelia\"\npasswordFile = \"{}\"\n",
                password.display()
            ),
            &[],
        )
        .unwrap();

        let Database::Postgres { url, password } = &config.database else {
            panic!("expected postgres");
        };
        assert_eq!(url.host_str(), Some("db.internal"));
        assert_eq!(password.as_ref().unwrap().value.expose_secret(), "hunter2");
    }

    #[test]
    fn file_options_can_come_from_the_environment() {
        let dir = TempDir::new();
        let token = dir.write("token", "t0ken");
        let config = Config::load(
            None,
            &env(&[(
                "ANGELIA_COORDINATOR_BOOTSTRAP_TOKEN_FILE",
                token.to_str().unwrap(),
            )]),
        )
        .unwrap();

        assert_eq!(
            config.bootstrap_token.unwrap().value.expose_secret(),
            "t0ken"
        );
    }

    #[test]
    fn credentials_directory_supplies_secrets_by_name() {
        let dir = TempDir::new();
        let credentials = dir.subdir("credentials");
        credentials.write("database.password", "from-systemd\n");
        credentials.write("tls.key", "key-bytes");
        credentials.write("bootstrapToken", "boot");
        let config = load(
            r#"
            [database]
            url = "postgresql://angelia@localhost/angelia"
            [tls]
            certificate = "/etc/angelia/cert.pem"
            "#,
            &[(
                "CREDENTIALS_DIRECTORY",
                credentials.path().to_str().unwrap(),
            )],
        )
        .unwrap();

        let Database::Postgres { password, .. } = &config.database else {
            panic!("expected postgres");
        };
        assert_eq!(
            password.as_ref().unwrap().value.expose_secret(),
            "from-systemd"
        );
        assert_eq!(config.tls.unwrap().key.value.expose_secret(), b"key-bytes");
        assert_eq!(
            config.bootstrap_token.unwrap().value.expose_secret(),
            "boot"
        );
    }

    #[test]
    fn literal_secrets_are_rejected_in_the_file() {
        for (toml, name) in [
            ("[database]\npassword = \"hunter2\"", "database.password"),
            ("bootstrapToken = \"hunter2\"", "bootstrapToken"),
            ("[tls]\nkey = \"hunter2\"", "tls.key"),
        ] {
            let error = load(toml, &[]).unwrap_err();
            let message = error.to_string();
            assert!(
                matches!(error, ConfigError::LiteralSecret { name: n, .. } if n == name),
                "{message}"
            );
            assert!(message.contains("File"), "{message}");
            assert!(message.contains("TOML"), "{message}");
            assert!(!message.contains("hunter2"), "{message}");
        }
    }

    #[test]
    fn literal_secrets_are_rejected_in_the_environment() {
        let error = Config::load(
            None,
            &env(&[("ANGELIA_COORDINATOR_DATABASE__PASSWORD", "hunter2")]),
        )
        .unwrap_err();
        let message = error.to_string();

        assert!(matches!(error, ConfigError::LiteralSecret { .. }));
        assert!(
            message.contains("ANGELIA_COORDINATOR_DATABASE__PASSWORD"),
            "{message}"
        );
        assert!(message.contains("database.passwordFile"), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }

    #[test]
    fn passwords_in_urls_are_rejected() {
        for url in [
            "postgres://angelia:hunter2@db/angelia",
            "postgres://angelia@db/angelia?password=hunter2",
        ] {
            let error = load(&format!("[database]\nurl = \"{url}\""), &[]).unwrap_err();
            assert!(matches!(error, ConfigError::PasswordInDatabaseUrl));
            assert!(!error.to_string().contains("hunter2"));
        }

        let error = load(
            "[otlp]\nendpoint = \"http://user:hunter2@collector:4318\"",
            &[],
        )
        .unwrap_err();
        assert!(matches!(error, ConfigError::CredentialsInOtlpEndpoint));
    }

    #[cfg(feature = "otlp")]
    #[test]
    fn https_otlp_endpoint_is_accepted_and_builds_an_exporter() {
        angelia_tls::install_crypto_provider();
        let config = load("[otlp]\nendpoint = \"https://collector.example:4318\"", &[]).unwrap();
        let endpoint = config.otlp_endpoint.as_ref().unwrap();

        assert_eq!(endpoint.scheme(), "https");
        let provider = crate::telemetry::tracer_provider(Some(endpoint)).unwrap();
        drop(provider);
    }

    #[test]
    fn invalid_settings_are_rejected() {
        assert!(matches!(
            load("[database]\nurl = \"mysql://db/angelia\"", &[]),
            Err(ConfigError::DatabaseScheme)
        ));
        assert!(matches!(
            load("[otlp]\nendpoint = \"grpc://collector:4317\"", &[]),
            Err(ConfigError::OtlpScheme)
        ));
        assert!(matches!(
            load("stateDir = \"relative\"", &[]),
            Err(ConfigError::RelativePath { option: "stateDir" })
        ));
        assert!(matches!(
            load("[tls]\ncertificate = \"/etc/cert.pem\"", &[]),
            Err(ConfigError::TlsKeyWithoutCertificate)
        ));
        assert!(matches!(
            load("[database]\npasswordFile = \"/run/secrets/db\"", &[]),
            Err(ConfigError::PasswordWithoutPostgres)
        ));

        let unknown = load("listenAdress = \"0.0.0.0:1\"", &[]).unwrap_err();
        assert!(unknown.to_string().contains("listenAdress"), "{unknown}");
    }

    #[test]
    fn missing_config_file_is_an_error() {
        let dir = TempDir::new();
        let result = Config::load(
            Some(&dir.path().join("absent.toml")),
            &Environment::default(),
        );
        assert!(matches!(result, Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn env_names_map_to_camel_case_keys() {
        assert_eq!(screaming_snake_to_camel("PASSWORD_FILE"), "passwordFile");
        assert_eq!(screaming_snake_to_camel("STATE_DIR"), "stateDir");
        assert_eq!(screaming_snake_to_camel("URL"), "url");
        assert_eq!(camel_to_screaming_snake("passwordFile"), "PASSWORD_FILE");
        assert_eq!(
            camel_to_screaming_snake("bootstrapToken"),
            "BOOTSTRAP_TOKEN"
        );
    }

    #[test]
    fn example_config_loads() {
        let dir = TempDir::new();
        let path = dir.write(
            "coordinator.toml",
            include_str!("../coordinator.example.toml"),
        );
        let credentials = dir.subdir("credentials");
        credentials.write("database.password", "pw");
        credentials.write("tls.key", "key");
        credentials.write("bootstrapToken", "token");

        let config = Config::load(
            Some(&path),
            &env(&[(
                "CREDENTIALS_DIRECTORY",
                credentials.path().to_str().unwrap(),
            )]),
        )
        .unwrap();

        assert!(matches!(config.database, Database::Postgres { .. }));
        assert!(config.tls.is_some());
        assert!(config.otlp_endpoint.is_some());
    }

    #[test]
    fn effective_config_redacts_every_secret() {
        let dir = TempDir::new();
        let credentials = dir.subdir("credentials");
        credentials.write("database.password", "db-secret-value");
        credentials.write("tls.key", "tls-secret-value");
        credentials.write("bootstrapToken", "token-secret-value");
        let config = load(
            r#"
            [database]
            url = "postgres://angelia@db/angelia"
            [tls]
            certificate = "/etc/angelia/cert.pem"
            "#,
            &[(
                "CREDENTIALS_DIRECTORY",
                credentials.path().to_str().unwrap(),
            )],
        )
        .unwrap();

        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = {
            let buffer = Arc::clone(&buffer);
            move || BufferWriter(Arc::clone(&buffer))
        };
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || config.log_effective());
        let logged = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        let debug = format!("{config:?}");

        for text in [&logged, &debug] {
            for value in ["db-secret-value", "tls-secret-value", "token-secret-value"] {
                assert!(!text.contains(value), "{value} leaked into {text}");
            }
        }
        assert_eq!(logged.matches(REDACTED).count(), 3, "{logged}");
        assert!(logged.contains("postgres at postgres://angelia@db/angelia"));
    }

    struct BufferWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for BufferWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
