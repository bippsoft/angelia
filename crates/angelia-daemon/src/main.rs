//! The `angelia-daemon` program, which runs on each development host and hosts agent sessions.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use url::Url;

mod client;
mod enroll;

/// State directory used when neither `--state-dir` nor `STATE_DIRECTORY` names one.
const DEFAULT_STATE_DIR: &str = "/var/lib/angelia-daemon";

/// The exit status when the coordinator refused a token, which the NixOS
/// unit lists in `RestartPreventExitStatus`, since retrying cannot help.
const EXIT_REFUSED: u8 = 2;

#[derive(Debug, Parser)]
#[command(name = "angelia-daemon", version, about)]
struct Cli {
    /// Without a command, the daemon starts and exits until #29 adds dial-out.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Enroll with a join token, or rotate the stored daemon token, then
    /// connect to the coordinator once.
    Enroll(EnrollArgs),
}

#[derive(Debug, Args)]
struct EnrollArgs {
    /// Base URL of the coordinator, such as `https://coordinator.example:8470`.
    #[arg(long, value_name = "URL")]
    coordinator: Url,

    /// File holding the join token. The systemd credential `joinToken` wins
    /// over it. Neither is read once the daemon holds a token.
    #[arg(long, value_name = "PATH")]
    join_token_file: Option<PathBuf>,

    /// Name the coordinator shows for this daemon, such as its host name.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,

    /// Directory holding the daemon token. Defaults to the first entry of
    /// `STATE_DIRECTORY`, then `/var/lib/angelia-daemon`.
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    // Before anything builds a rustls configuration, per ADR 0034.
    angelia_tls::install_crypto_provider();
    match Cli::parse().command {
        None => ExitCode::SUCCESS,
        Some(Command::Enroll(args)) => enroll(args),
    }
}

fn enroll(args: EnrollArgs) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("angelia-daemon: cannot start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let env_path = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let state_dir = args
        .state_dir
        .or_else(|| {
            // systemd separates several state directories with colons.
            let value = std::env::var("STATE_DIRECTORY").ok()?;
            value
                .split(':')
                .next()
                .filter(|first| !first.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR));
    let result = client::Coordinator::new(args.coordinator)
        .map_err(enroll::EnrollError::from)
        .map(|coordinator| enroll::Options {
            coordinator,
            state_dir,
            join_token_file: args.join_token_file,
            credentials_dir: env_path("CREDENTIALS_DIRECTORY"),
            name: args.name,
        });
    let result = match result {
        Ok(options) => runtime.block_on(enroll::enroll(options)),
        Err(error) => Err(error),
    };
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("angelia-daemon: {error}");
            if error.is_refusal() {
                ExitCode::from(EXIT_REFUSED)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;
    use clap::Parser as _;

    use super::{Cli, Command};

    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-daemon");
    }

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn enroll_needs_a_coordinator_url() {
        assert!(Cli::try_parse_from(["angelia-daemon", "enroll"]).is_err());
        let cli = Cli::try_parse_from([
            "angelia-daemon",
            "enroll",
            "--coordinator",
            "http://127.0.0.1:8470",
            "--name",
            "devbox",
        ])
        .unwrap();
        let Some(Command::Enroll(args)) = cli.command else {
            panic!("expected enroll");
        };
        assert_eq!(args.coordinator.as_str(), "http://127.0.0.1:8470/");
        assert_eq!(args.name.as_deref(), Some("devbox"));
        assert!(
            Cli::try_parse_from(["angelia-daemon"])
                .unwrap()
                .command
                .is_none()
        );
    }
}
