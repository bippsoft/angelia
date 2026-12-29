//! The `angelia-daemon` program, which runs on each development host and hosts agent sessions.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use url::Url;

mod agent;
mod approval;
mod client;
mod dial;
mod enroll;
mod environment;
mod forge;
mod harness;
mod landing;
mod repository;
mod review;
mod rpc;
mod secret;
mod session;
mod signing;
mod workspace;

/// State directory used when neither `--state-dir` nor `STATE_DIRECTORY` names one.
const DEFAULT_STATE_DIR: &str = "/var/lib/angelia-daemon";

/// The exit status when the coordinator refused a token, which the NixOS
/// unit lists in `RestartPreventExitStatus`, since retrying cannot help.
const EXIT_REFUSED: u8 = 2;

#[derive(Debug, Parser)]
#[command(name = "angelia-daemon", version, about)]
struct Cli {
    /// Without a command, the daemon starts and exits, since it has no
    /// coordinator to dial.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Enroll with a join token, or rotate the stored daemon token, then
    /// stay connected to the coordinator and reconnect when the connection
    /// is lost.
    Run(CoordinatorArgs),

    /// Enroll with a join token, or rotate the stored daemon token, then
    /// connect to the coordinator once.
    Enroll(CoordinatorArgs),

    /// Relays MCP between `claude` and the permission server of the daemon
    /// listening on SOCKET, which `claude` starts under ADR 0070.
    #[command(name = "mcp-relay", hide = true)]
    McpRelay {
        /// The Unix socket of the permission server.
        socket: PathBuf,
    },
}

#[derive(Debug, Args)]
struct CoordinatorArgs {
    /// Base URL of the coordinator, such as `https://coordinator.example:8470`.
    #[arg(long, value_name = "URL", env = "ANGELIA_DAEMON_COORDINATOR_URL")]
    coordinator: Url,

    /// File holding the join token. The systemd credential `joinToken` wins
    /// over it. Neither is read once the daemon holds a token.
    #[arg(long, value_name = "PATH", env = "ANGELIA_DAEMON_JOIN_TOKEN_FILE")]
    join_token_file: Option<PathBuf>,

    /// Name the coordinator shows for this daemon, such as its host name.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,

    /// Directory holding the `claude` and `codex` binaries the daemon starts
    /// agents from, which the modules set to the `bin` of the tools package.
    /// Without it the daemon starts no agent.
    #[arg(long, value_name = "PATH", env = "ANGELIA_DAEMON_AGENT_DIR")]
    agent_dir: Option<PathBuf>,

    /// File of the OpenPGP public keys that may sign a landing, armored or
    /// binary. Without it the daemon lands nothing.
    #[arg(long, value_name = "PATH", env = "ANGELIA_DAEMON_SIGNERS_FILE")]
    signers_file: Option<PathBuf>,

    /// File holding the GitHub token the daemon opens pull requests and
    /// reads checks with. The systemd credential `githubToken` wins over it.
    #[arg(long, value_name = "PATH", env = "ANGELIA_DAEMON_GITHUB_TOKEN_FILE")]
    github_token_file: Option<PathBuf>,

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
        Some(Command::Run(args)) => with_options(args, |options| async move {
            dial::run(options, dial::Timing::DEFAULT, terminated())
                .await
                .map(|()| "Stopped.".to_owned())
        }),
        Some(Command::Enroll(args)) => with_options(args, enroll::enroll),
        Some(Command::McpRelay { socket }) => agent::claude::relay(&socket),
    }
}

/// Builds the options from `args`, runs `command` on a single-threaded
/// runtime, and turns its result into the exit status.
fn with_options<F, Fut>(args: CoordinatorArgs, command: F) -> ExitCode
where
    F: FnOnce(enroll::Options) -> Fut,
    Fut: Future<Output = Result<String, enroll::EnrollError>>,
{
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
            agent_dir: args.agent_dir,
            signers_file: args.signers_file,
            github_token_file: args.github_token_file,
        });
    let result = match result {
        Ok(options) => runtime.block_on(command(options)),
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

/// Completes on SIGTERM, which systemd and launchd send to stop the
/// service, or on SIGINT.
async fn terminated() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => terminate,
        Err(error) => {
            eprintln!("angelia-daemon: cannot watch for SIGTERM: {error}");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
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
    fn run_and_enroll_need_a_coordinator_url() {
        for command in ["run", "enroll"] {
            // The variable would supply the URL, so the test makes sure it is unset.
            if std::env::var_os("ANGELIA_DAEMON_COORDINATOR_URL").is_none() {
                assert!(Cli::try_parse_from(["angelia-daemon", command]).is_err());
            }
            let cli = Cli::try_parse_from([
                "angelia-daemon",
                command,
                "--coordinator",
                "http://127.0.0.1:8470",
                "--name",
                "devbox",
            ])
            .unwrap();
            let (Some(Command::Run(args)) | Some(Command::Enroll(args))) = cli.command else {
                panic!("expected {command}");
            };
            assert_eq!(args.coordinator.as_str(), "http://127.0.0.1:8470/");
            assert_eq!(args.name.as_deref(), Some("devbox"));
        }
        assert!(
            Cli::try_parse_from(["angelia-daemon"])
                .unwrap()
                .command
                .is_none()
        );
    }

    #[test]
    fn the_secret_path_and_the_url_can_come_from_the_environment() {
        let command = Cli::command();
        let run = command.find_subcommand("run").unwrap();
        let env = |id: &str| {
            run.get_arguments()
                .find(|arg| arg.get_id() == id)
                .and_then(|arg| arg.get_env())
                .map(|name| name.to_string_lossy().into_owned())
        };
        assert_eq!(
            env("join_token_file").as_deref(),
            Some("ANGELIA_DAEMON_JOIN_TOKEN_FILE")
        );
        assert_eq!(
            env("coordinator").as_deref(),
            Some("ANGELIA_DAEMON_COORDINATOR_URL")
        );
        assert_eq!(
            env("agent_dir").as_deref(),
            Some("ANGELIA_DAEMON_AGENT_DIR")
        );
        assert_eq!(
            env("signers_file").as_deref(),
            Some("ANGELIA_DAEMON_SIGNERS_FILE")
        );
        assert_eq!(
            env("github_token_file").as_deref(),
            Some("ANGELIA_DAEMON_GITHUB_TOKEN_FILE")
        );
    }

    #[test]
    fn no_variable_that_configures_the_daemon_reaches_an_agent() {
        let command = Cli::command();
        for subcommand in command.get_subcommands() {
            for name in subcommand.get_arguments().filter_map(|arg| arg.get_env()) {
                let name = name.to_string_lossy();
                assert!(
                    crate::agent::DAEMON_VARIABLES.contains(&name.as_ref()),
                    "{name}"
                );
            }
        }
    }
}
