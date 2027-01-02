//! The `angelia-coordinator` program, which joins daemons into one system and holds tasks, tenancy and audit.

use std::future::Future;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use angelia_coordinator::auth::{
    Accounts, BOOTSTRAP_TOKEN_LIFETIME, DEFAULT_OWNER_SUBJECT, StartBootstrap,
};
use angelia_coordinator::config::{Config, Environment};
use angelia_coordinator::passkey::Passkeys;
use angelia_coordinator::secret::{SecretLoader, SecretSpec};
use angelia_coordinator::server::web::WebDir;
use angelia_coordinator::server::{self, BOOTSTRAP_PATH, Server};
use angelia_coordinator::storage::{self, Storage};
use angelia_coordinator::telemetry::Telemetry;
use clap::{Args, Parser, Subcommand};
use secrecy::{ExposeSecret as _, SecretString};

#[derive(Debug, Parser)]
#[command(name = "angelia-coordinator", version, about)]
struct Cli {
    /// Path of the TOML configuration file. Without it, defaults and the environment apply.
    #[arg(long, value_name = "PATH", global = true)]
    config: Option<PathBuf>,

    /// Without a command, the coordinator starts and serves clients until
    /// SIGTERM or SIGINT.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Manage the local owner account.
    #[command(subcommand)]
    Owner(OwnerCommand),
}

#[derive(Debug, Subcommand)]
enum OwnerCommand {
    /// Create the owner account with a password, using the bootstrap token once.
    Bootstrap(BootstrapArgs),
}

#[derive(Debug, Args)]
struct BootstrapArgs {
    /// File holding the bootstrap token, or `-` for one line of standard
    /// input. Without it, the configured `bootstrapTokenFile` or its
    /// credential is used.
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,

    /// File holding the new password, or `-` for one line of standard input.
    /// When both are `-`, the token is the first line and the password the second.
    #[arg(long, value_name = "PATH")]
    password_file: PathBuf,

    /// Username of the owner, which is its subject under the `local` issuer.
    #[arg(long, default_value = DEFAULT_OWNER_SUBJECT)]
    username: String,

    /// Name shown for the owner in clients.
    #[arg(long, value_name = "NAME")]
    display_name: Option<String>,
}

/// The token named by `--token-file`, read through the secret loader.
const TOKEN_ARG: SecretSpec = SecretSpec {
    name: "bootstrap token",
    file_option: "--token-file",
};

/// The password named by `--password-file`, read through the secret loader.
const PASSWORD_ARG: SecretSpec = SecretSpec {
    name: "password",
    file_option: "--password-file",
};

fn main() -> ExitCode {
    // Before anything builds a rustls configuration, per ADR 0034.
    angelia_tls::install_crypto_provider();

    let cli = Cli::parse();

    // Tracing is configured by the file, so a load error goes to stderr directly.
    let config = match Config::load(cli.config.as_deref(), &Environment::from_process()) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("angelia-coordinator: {error}");
            return ExitCode::FAILURE;
        }
    };

    let telemetry = match Telemetry::init(&config.log, config.otlp_endpoint.as_ref()) {
        Ok(telemetry) => telemetry,
        Err(error) => {
            eprintln!("angelia-coordinator: {error}");
            return ExitCode::FAILURE;
        }
    };

    let status = match cli.command {
        None => {
            config.log_effective();
            block_on(Flavor::MultiThread, start(&config))
        }
        Some(Command::Owner(OwnerCommand::Bootstrap(args))) => {
            block_on(Flavor::CurrentThread, bootstrap_owner(&config, args))
        }
    };

    telemetry.shutdown();
    status
}

/// The server answers many clients at once and the subcommand does one thing.
enum Flavor {
    MultiThread,
    CurrentThread,
}

fn block_on(flavor: Flavor, future: impl Future<Output = ExitCode>) -> ExitCode {
    let mut builder = match flavor {
        Flavor::MultiThread => tokio::runtime::Builder::new_multi_thread(),
        Flavor::CurrentThread => tokio::runtime::Builder::new_current_thread(),
    };
    match builder.enable_all().build() {
        Ok(runtime) => runtime.block_on(future),
        Err(error) => {
            tracing::error!(%error, "cannot start the async runtime");
            ExitCode::FAILURE
        }
    }
}

/// Opens or creates the database, applies its migrations, issues the
/// bootstrap token while no owner exists, and serves clients.
async fn start(config: &Config) -> ExitCode {
    let storage = match storage::open(&config.database).await {
        Ok(storage) => storage,
        Err(error) => {
            tracing::error!(%error, "cannot open storage");
            return ExitCode::FAILURE;
        }
    };
    let accounts = Accounts::new(Arc::clone(&storage));
    let started = accounts
        .start_bootstrap(config.bootstrap_token.as_ref(), SystemTime::now())
        .await;

    let valid_for_minutes = BOOTSTRAP_TOKEN_LIFETIME.as_secs() / 60;
    match started {
        Ok(StartBootstrap::OwnerExists) => {
            tracing::info!("the owner account exists, so no bootstrap token is issued");
        }
        Ok(StartBootstrap::Configured { origin, .. }) => {
            tracing::warn!(
                origin = %origin,
                valid_for_minutes,
                path = BOOTSTRAP_PATH,
                "no owner account exists. Set it up through the web client or `angelia-coordinator owner bootstrap` with the configured bootstrap token before it expires"
            );
        }
        Ok(StartBootstrap::Generated { token, .. }) => {
            // The one place a token is logged, under ADR 0011 and ADR 0039.
            tracing::warn!(
                bootstrap_token = token.expose_secret(),
                valid_for_minutes,
                path = BOOTSTRAP_PATH,
                "no owner account exists. Set it up through the web client or `angelia-coordinator owner bootstrap` with this bootstrap token before it expires. Only its hash is stored, so it is not printed again"
            );
        }
        Err(error) => {
            tracing::error!(%error, "cannot issue the bootstrap token");
            storage.close().await;
            return ExitCode::FAILURE;
        }
    }

    let status = serve(config, Arc::clone(&storage), accounts).await;
    storage.close().await;
    status
}

/// Listens on `listenAddress`, with TLS when it is configured, until a signal.
async fn serve(config: &Config, storage: Arc<dyn Storage>, accounts: Accounts) -> ExitCode {
    let tls = match &config.tls {
        None => None,
        Some(tls) => match server::tls::acceptor(tls) {
            Ok(acceptor) => Some(acceptor),
            Err(error) => {
                tracing::error!(%error, "cannot set up TLS");
                return ExitCode::FAILURE;
            }
        },
    };
    let web = match config.web_dir.as_deref().map(WebDir::open).transpose() {
        Ok(web) => web,
        Err(error) => {
            tracing::error!(%error, "cannot serve the web client from `webDir` or `ANGELIA_WEB_DIR`");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(config.listen_address).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%error, address = %config.listen_address, "cannot listen");
            return ExitCode::FAILURE;
        }
    };
    let address = listener
        .local_addr()
        .map_or_else(|_| config.listen_address.to_string(), |a| a.to_string());
    let shutdown = shutdown_signal();
    tracing::info!(address, tls = tls.is_some(), "listening");
    let passkeys = config
        .webauthn
        .clone()
        .map(|relying_party| Passkeys::new(Arc::clone(&storage), relying_party));
    let server = Server::new(storage, accounts, tls, config.trusted_proxies.clone());
    match passkeys {
        Some(passkeys) => server.enable_passkeys(passkeys),
        None => tracing::info!("passkeys are off, since `webauthn.rpId` is unset"),
    }
    match web {
        Some(web) => server.serve_web(web),
        None => tracing::info!("no web build is configured, so only the API is served"),
    }
    server.serve(listener, shutdown).await;
    ExitCode::SUCCESS
}

/// Returns a future that completes on SIGTERM, which systemd and container runtimes send, or on
/// SIGINT.
///
/// The SIGTERM handler is installed by this call, not by the first poll of the future, so a
/// SIGTERM that arrives between the `listening` log line and the start of serving still stops
/// the server gracefully.
fn shutdown_signal() -> impl Future<Output = ()> {
    #[cfg(unix)]
    let terminate = {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(terminate) => Some(terminate),
            Err(error) => {
                tracing::warn!(%error, "cannot watch for SIGTERM, so only SIGINT stops the server");
                None
            }
        }
    };
    async move {
        #[cfg(unix)]
        match terminate {
            Some(mut terminate) => {
                tokio::select! {
                    _ = terminate.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            None => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("received a signal to stop");
    }
}

/// `angelia-coordinator owner bootstrap`.
async fn bootstrap_owner(config: &Config, args: BootstrapArgs) -> ExitCode {
    match try_bootstrap_owner(config, args).await {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("angelia-coordinator: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn try_bootstrap_owner(config: &Config, args: BootstrapArgs) -> Result<String, String> {
    // With both read from standard input, the token is read first, so it is the first line.
    let token = match &args.token_file {
        Some(path) => read_argument(&TOKEN_ARG, path)?,
        None => match &config.bootstrap_token {
            Some(resolved) => {
                tracing::info!(origin = %resolved.origin, "using the configured bootstrap token");
                resolved.value.clone()
            }
            None => {
                return Err(
                    "no bootstrap token given. Pass --token-file, or set `bootstrapTokenFile`"
                        .to_owned(),
                );
            }
        },
    };
    let password = read_argument(&PASSWORD_ARG, &args.password_file)?;

    let storage = storage::open(&config.database)
        .await
        .map_err(|error| format!("cannot open storage: {error}"))?;
    let accounts = Accounts::new(Arc::clone(&storage));
    let result = accounts
        .bootstrap_owner(
            &token,
            &args.username,
            args.display_name.as_deref(),
            &password,
            SystemTime::now(),
        )
        .await;
    storage.close().await;

    let owner = result.map_err(|error| error.to_string())?;
    tracing::info!(user = %owner.id, subject = %owner.identity.subject, "created the owner account");
    Ok(format!(
        "Created the owner account `{}` with id {}. Log in with this username and password.",
        owner.identity.subject, owner.id
    ))
}

/// Reads a secret named on the command line, from standard input for `-`
/// and otherwise through the loader every secret goes through.
fn read_argument(spec: &SecretSpec, path: &Path) -> Result<SecretString, String> {
    if path == Path::new("-") {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|error| {
                format!("cannot read the {} from standard input: {error}", spec.name)
            })?;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        if line.is_empty() {
            return Err(format!("the {} from standard input is empty", spec.name));
        }
        return Ok(SecretString::from(line));
    }

    // A relative path names a file below the working directory, which the
    // loader accepts only once it is absolute.
    let path = std::path::absolute(path)
        .map_err(|error| format!("cannot resolve `{}`: {error}", spec.file_option))?;
    match SecretLoader::new(None).load_string(spec, Some(&path)) {
        Ok(Some(resolved)) => Ok(resolved.value),
        Ok(None) => Err(format!("`{}` names no file", spec.file_option)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::{Cli, Command, OwnerCommand};
    use clap::Parser as _;

    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-coordinator");
    }

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn owner_bootstrap_takes_the_config_before_or_after_the_command() {
        for argv in [
            &[
                "angelia-coordinator",
                "--config",
                "/etc/c.toml",
                "owner",
                "bootstrap",
                "--password-file",
                "-",
            ][..],
            &[
                "angelia-coordinator",
                "owner",
                "bootstrap",
                "--password-file",
                "-",
                "--config",
                "/etc/c.toml",
            ],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            assert_eq!(
                cli.config.as_deref(),
                Some(std::path::Path::new("/etc/c.toml"))
            );
            let Some(Command::Owner(OwnerCommand::Bootstrap(args))) = cli.command else {
                panic!("expected owner bootstrap");
            };
            assert_eq!(args.username, "owner");
            assert!(args.token_file.is_none());
        }
    }

    #[test]
    fn owner_bootstrap_requires_a_password_file() {
        assert!(Cli::try_parse_from(["angelia-coordinator", "owner", "bootstrap"]).is_err());
    }
}
