//! The harnesses the daemon offers, which `harness/list` reports under
//! ADR 0060 and ADR 0080.
//!
//! A harness is ready when its binary is in the agent directory and, for
//! Codex, when an App Server started for no task answered `model/list`.
//! The daemon keeps a Codex answer for [`MODELS_FRESH`], so a client that
//! asks again does not start a process each time, and a later answer
//! reflects a change of the account or the pinned version.
//!
//! Claude Code lists no models itself, so the daemon reports the models it
//! carries for the pinned `claude` under ADR 0083, with no thinking levels,
//! and both modes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use angelia_protocol::harness::{Harness, HarnessListResult, HarnessModel};
use angelia_protocol::session::Mode;

use crate::agent::{Agent, Supervisor, claude, codex};

/// How long the daemon waits for the App Server to list its models. It is
/// shorter than the 30 s a client waits for an answer under ADR 0046, so a
/// stuck server still leaves time to answer that Codex is not ready.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a Codex model list stays in use.
pub const MODELS_FRESH: Duration = Duration::from_secs(600);

/// What `harness/list` reads from.
pub struct Harnesses {
    supervisor: Supervisor,
    /// The directory the App Server of `model/list` runs in.
    dir: PathBuf,
    timeout: Duration,
    /// Variables for the App Server, which only tests set.
    env: BTreeMap<String, String>,
    /// The last Codex model list and when it was read.
    codex: tokio::sync::Mutex<Option<(Instant, Vec<HarnessModel>)>>,
}

impl Harnesses {
    /// The harnesses `supervisor` starts, with the App Server of
    /// `model/list` in `harness` under the state directory `state`.
    pub fn new(supervisor: Supervisor, state: &Path) -> Self {
        Self {
            supervisor,
            dir: state.join("harness"),
            timeout: PROBE_TIMEOUT,
            env: BTreeMap::new(),
            codex: tokio::sync::Mutex::new(None),
        }
    }

    /// The same harnesses with the App Server of `model/list` given `env`
    /// and `timeout`.
    #[cfg(test)]
    pub fn with(mut self, env: BTreeMap<String, String>, timeout: Duration) -> Self {
        self.env = env;
        self.timeout = timeout;
        self
    }

    /// Every harness the daemon offers.
    pub async fn list(&self) -> HarnessListResult {
        HarnessListResult {
            harnesses: vec![self.claude(), self.codex().await],
        }
    }

    fn claude(&self) -> Harness {
        let error = self.supervisor.binary(Agent::Claude).err();
        Harness {
            agent: Agent::Claude.binary().to_owned(),
            name: "Claude Code".to_owned(),
            ready: error.is_none(),
            error: error.map(|error| error.to_string()),
            models: claude::models(),
            modes: vec![Mode::Build, Mode::Plan],
        }
    }

    async fn codex(&self) -> Harness {
        let (models, error) = match self.codex_models().await {
            Ok(models) => (models, None),
            Err(error) => {
                eprintln!("Codex is not ready for `harness/list`: {error}.");
                (Vec::new(), Some(error))
            }
        };
        Harness {
            agent: Agent::Codex.binary().to_owned(),
            name: "Codex".to_owned(),
            ready: error.is_none(),
            error,
            models,
            modes: vec![Mode::Build, Mode::Plan],
        }
    }

    /// The Codex models, read again once the kept list is stale. Callers
    /// wait on one another, so one App Server runs at a time.
    async fn codex_models(&self) -> Result<Vec<HarnessModel>, String> {
        let mut kept = self.codex.lock().await;
        if let Some((read, models)) = kept.as_ref()
            && read.elapsed() < MODELS_FRESH
        {
            return Ok(models.clone());
        }
        self.supervisor
            .binary(Agent::Codex)
            .map_err(|error| error.to_string())?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|error| format!("cannot create {}: {error}", self.dir.display()))?;
        let listed = codex::models(&self.supervisor, &self.dir, self.env.clone());
        let models = tokio::time::timeout(self.timeout, listed)
            .await
            .map_err(|_| {
                format!(
                    "codex did not list its models within {} s",
                    self.timeout.as_secs()
                )
            })??;
        *kept = Some((Instant::now(), models.clone()));
        Ok(models)
    }
}

#[cfg(test)]
mod tests;
