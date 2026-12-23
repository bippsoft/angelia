//! The `angelia-coordinator` program, which joins daemons into one system and holds tasks, tenancy and audit.

use std::path::PathBuf;
use std::process::ExitCode;

use angelia_coordinator::config::{Config, Environment};
use angelia_coordinator::telemetry::Telemetry;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "angelia-coordinator", version, about)]
struct Cli {
    /// Path of the TOML configuration file. Without it, defaults and the environment apply.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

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

    config.log_effective();

    telemetry.shutdown();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::Cli;

    #[test]
    fn binary_name_matches_adr_0001() {
        assert_eq!(env!("CARGO_BIN_NAME"), "angelia-coordinator");
    }

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }
}
