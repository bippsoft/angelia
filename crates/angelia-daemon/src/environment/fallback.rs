//! The generated fallback flake of a task environment, the last source of
//! ADR 0018, under ADR 0066.
//!
//! A workspace with no `.envrc`, no `flake.nix` and no `devenv.nix` gets
//! the devShell of a flake the daemon generates from the repository's
//! `packages`. Its one input is the nixpkgs the daemon was built with, a
//! store path the daemon package names in `ANGELIA_NIXPKGS`, so it
//! evaluates without the network. The flake lives in
//! `fallback/<key>/flake.nix` in the state directory and never in the
//! workspace, and the daemon writes it again before every build, so an edit
//! to it does not last. A cache hit reads none of it.
//!
//! The shell builds and caches as a flake devShell does under ADR 0062. The
//! key covers the system, the flake output and the text of the generated
//! flake, which holds the nixpkgs path and the packages.

use std::path::{Path, PathBuf};

use angelia_protocol::environment::{EnvironmentSource, EnvironmentStatus, FlakeShell};
use angelia_protocol::workspace::Workspace;
use sha2::{Digest as _, Sha256};

use super::flake::{self, DevShells, Shell};
use super::{EnvironmentError, ResolvedEnvironment};
use crate::enroll;

/// The directory in the state directory holding the generated flakes.
pub const DIR: &str = "fallback";

/// The variable naming the nixpkgs store path of the generated flake.
pub const NIXPKGS: &str = "ANGELIA_NIXPKGS";

/// The file name of the generated flake.
const FILE: &str = "flake.nix";

/// The generated fallback flakes of this daemon.
pub struct Fallback {
    state: PathBuf,
    nixpkgs: Option<String>,
}

impl Fallback {
    /// Generates flakes with `nixpkgs` as their input, or refuses to
    /// without one.
    pub fn new(state: &Path, nixpkgs: Option<String>) -> Self {
        Self {
            state: state.to_owned(),
            nixpkgs: nixpkgs.filter(|nixpkgs| !nixpkgs.is_empty()),
        }
    }

    /// Takes nixpkgs from `ANGELIA_NIXPKGS`.
    pub fn from_env(state: &Path) -> Self {
        Self::new(state, std::env::var(NIXPKGS).ok())
    }

    /// Resolves the devShell of the flake generated for `workspace` with
    /// `packages`. `status` receives the status while the shell builds.
    pub async fn resolve(
        &self,
        devshells: &DevShells,
        workspace: &Workspace,
        packages: &[String],
        rebuild: bool,
        status: &(dyn Fn(&EnvironmentStatus) + Sync),
    ) -> Result<(ResolvedEnvironment, FlakeShell), EnvironmentError> {
        let nixpkgs = self.nixpkgs()?;
        let system = flake::system();
        let output = format!("devShells.{system}.default");
        let text = generate(nixpkgs, &system, packages);
        let key = key(&system, &output, &text);
        let dir = self.state.join(DIR).join(&key);
        let Some(dir_text) = dir.to_str() else {
            return Err(EnvironmentError::Refused(format!(
                "the state directory {} is not UTF-8, so it cannot hold a flake",
                self.state.display()
            )));
        };
        let reference = format!("path:{dir_text}");
        let shell = Shell {
            task: &workspace.task,
            source: EnvironmentSource::Fallback,
            flake: &reference,
            output: &output,
            key: Some(&key),
        };
        let prepare = || -> Result<(), EnvironmentError> {
            enroll::write_private(&dir, FILE, text.as_bytes())?;
            Ok(())
        };
        let built = devshells.shell(&shell, rebuild, &prepare, status).await?;
        let flake = FlakeShell {
            shell: output,
            lock: None,
            lock_drift: false,
            cache_hit: built.cache_hit,
            build_ms: built.build_ms,
        };
        Ok((
            flake::resolved(EnvironmentSource::Fallback, built.variables),
            flake,
        ))
    }

    /// The nixpkgs path, which must be absolute and stand in a flake
    /// reference and a Nix string as it is.
    fn nixpkgs(&self) -> Result<&str, EnvironmentError> {
        let Some(nixpkgs) = self.nixpkgs.as_deref() else {
            return Err(EnvironmentError::Refused(format!(
                "the workspace has no .envrc, flake.nix or devenv.nix, and this daemon cannot generate a fallback flake since {NIXPKGS} names no nixpkgs"
            )));
        };
        let fits = nixpkgs.starts_with('/')
            && nixpkgs
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._+-".contains(c));
        if !fits {
            return Err(EnvironmentError::Refused(format!(
                "{NIXPKGS} is `{nixpkgs}`, which is not an absolute path of letters, digits, `/`, `.`, `_`, `+` and `-`"
            )));
        }
        Ok(nixpkgs)
    }
}

/// The text of the flake whose `devShells.<system>.default` holds
/// `packages` from `nixpkgs`. Each name of a package is quoted, which
/// `check_package` of the registry allows without an escape.
fn generate(nixpkgs: &str, system: &str, packages: &[String]) -> String {
    let mut lines = vec![
        "# Generated by angelia-daemon under ADR 0066 for a repository without Nix.".to_owned(),
        "# The daemon writes this file again before each build.".to_owned(),
        "{".to_owned(),
        format!("  inputs.nixpkgs.url = \"path:{nixpkgs}\";"),
        String::new(),
        "  outputs =".to_owned(),
        "    { nixpkgs, ... }:".to_owned(),
        "    let".to_owned(),
        format!("      pkgs = nixpkgs.legacyPackages.{system};"),
        "    in".to_owned(),
        "    {".to_owned(),
        format!("      devShells.{system}.default = pkgs.mkShell {{"),
        "        packages = [".to_owned(),
    ];
    for package in packages {
        let path: Vec<String> = package
            .split('.')
            .map(|name| format!("\"{name}\""))
            .collect();
        lines.push(format!("          pkgs.{}", path.join(".")));
    }
    lines.extend(["        ];", "      };", "    };", "}", ""].map(str::to_owned));
    lines.join("\n")
}

/// The cache key of the generated flake `text`.
fn key(system: &str, output: &str, text: &str) -> String {
    let mut hasher = Sha256::new();
    for part in ["angelia-fallback-1", system, output, text] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;
