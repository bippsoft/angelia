//! The last resolution of each task's environment, under ADR 0078.
//!
//! The daemon keeps one [`TaskEnvironment`] per task, so a client that
//! connects later, or reloads, reads what an earlier resolution found
//! through `environment/list`. Each outcome of `environment/resolve` and
//! of the resolution `turn/start` makes replaces the task's record, and a
//! devShell that builds shows as `building` with the last lines of its
//! build until the build ends.
//!
//! The outcomes live in `environment-records.json` in the state directory,
//! mode 0600, written whole through [`enroll::store`] on each change. A
//! build that has not ended lives only in memory, since a restart ends the
//! build, so the record after a restart is the last outcome. Removing a
//! task's workspace forgets its record.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use angelia_protocol::environment::{
    Environment, EnvironmentPhase, EnvironmentSource, EnvironmentStatus, TaskEnvironment,
};
use angelia_protocol::task::TaskId;
use serde::{Deserialize, Serialize};

use super::EnvironmentError;
use crate::enroll::{self, EnrollError};
use crate::repository;

/// The file in the state directory holding the outcomes.
pub const FILE: &str = "environment-records.json";

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    environments: Vec<TaskEnvironment>,
}

/// The last resolution of each task and the file that keeps the outcomes.
pub struct Records {
    state: PathBuf,
    /// The outcomes, as the file holds them once the last write ended.
    settled: Mutex<BTreeMap<TaskId, TaskEnvironment>>,
    /// The devShells that build now.
    building: Mutex<BTreeMap<TaskId, TaskEnvironment>>,
    /// Held across each write of the file, so one outcome cannot replace
    /// another's.
    writing: tokio::sync::Mutex<()>,
}

impl Records {
    /// Reads the outcomes from the state directory. A missing file holds
    /// none.
    pub fn load(state: &Path) -> Result<Self, EnrollError> {
        let stored: Stored = repository::read_state(state, FILE)?;
        let settled = stored
            .environments
            .into_iter()
            .map(|record| (record.task.clone(), record))
            .collect();
        Ok(Self {
            state: state.to_owned(),
            settled: Mutex::new(settled),
            building: Mutex::new(BTreeMap::new()),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    /// Every record, ordered by task id. A build that has not ended stands
    /// in for the outcome before it.
    pub fn list(&self) -> Vec<TaskEnvironment> {
        let mut records = lock(&self.settled).clone();
        records.extend(lock(&self.building).clone());
        records.into_values().collect()
    }

    /// Records a status of a devShell that builds. The ready and failed
    /// statuses end a build and carry its last lines, and the outcome that
    /// follows them replaces the record.
    pub fn status(&self, status: &EnvironmentStatus) {
        let record = TaskEnvironment {
            task: status.task.clone(),
            phase: EnvironmentPhase::Building,
            source: Some(status.source),
            shell: Some(status.shell.clone()),
            log: status.log.clone(),
            error: None,
            approval: None,
            environment: None,
        };
        lock(&self.building).insert(status.task.clone(), record);
    }

    /// Records the outcome of a resolution of `task` and returns the record
    /// that replaced the earlier one. An error that says nothing of the
    /// environment, such as a state file that could not be written, ends a
    /// build and records nothing. A record that could not be written stays
    /// in memory, so clients still read it until the daemon restarts.
    pub async fn settle(
        &self,
        task: &TaskId,
        outcome: Result<&Environment, &EnvironmentError>,
    ) -> Option<TaskEnvironment> {
        let build = lock(&self.building).remove(task);
        let record = outcome_record(task, outcome, build)?;
        let written = self
            .write(|settled| {
                settled.insert(task.clone(), record.clone());
            })
            .await;
        if let Err(error) = written {
            eprintln!("Kept the environment of task {task} in memory only: {error}.");
        }
        Some(record)
    }

    /// Forgets the record of `task`, whose workspace is gone.
    pub async fn forget(&self, task: &TaskId) -> Result<(), EnrollError> {
        lock(&self.building).remove(task);
        if !lock(&self.settled).contains_key(task) {
            return Ok(());
        }
        self.write(|settled| {
            settled.remove(task);
        })
        .await
    }

    /// Applies `change` to the outcomes and writes them.
    async fn write(
        &self,
        change: impl FnOnce(&mut BTreeMap<TaskId, TaskEnvironment>),
    ) -> Result<(), EnrollError> {
        let _writing = self.writing.lock().await;
        let environments = {
            let mut settled = lock(&self.settled);
            change(&mut settled);
            settled.values().cloned().collect()
        };
        let text = serde_json::to_vec_pretty(&Stored { environments })
            .expect("the environment records serialize");
        enroll::store(&self.state, FILE, text).await
    }
}

/// The record an outcome leaves, with the `build` that led to it.
fn outcome_record(
    task: &TaskId,
    outcome: Result<&Environment, &EnvironmentError>,
    build: Option<TaskEnvironment>,
) -> Option<TaskEnvironment> {
    let mut record = TaskEnvironment {
        task: task.clone(),
        phase: EnvironmentPhase::Failed,
        source: build.as_ref().and_then(|build| build.source),
        shell: build.as_ref().and_then(|build| build.shell.clone()),
        log: build.map(|build| build.log).unwrap_or_default(),
        error: None,
        approval: None,
        environment: None,
    };
    match outcome {
        Ok(environment) => {
            record.phase = EnvironmentPhase::Ready;
            if record.source != Some(environment.source) {
                record.log.clear();
            }
            record.source = Some(environment.source);
            record.shell = environment.flake.as_ref().map(|flake| flake.shell.clone());
            record.environment = Some(environment.clone());
        }
        Err(EnvironmentError::Unapproved(request)) => {
            record.phase = EnvironmentPhase::Approval;
            record.source = Some(EnvironmentSource::Envrc);
            record.shell = None;
            record.log.clear();
            record.approval = Some((**request).clone());
        }
        Err(error @ (EnvironmentError::Build(status) | EnvironmentError::Unsupported(status))) => {
            record.source = Some(status.source);
            record.shell = Some(status.shell.clone());
            record.log = status.log.clone();
            record.error = Some(status.error.clone().unwrap_or_else(|| error.to_string()));
        }
        Err(error @ EnvironmentError::Refused(_)) => record.error = Some(error.to_string()),
        Err(EnvironmentError::State(_)) => return None,
    }
    Some(record)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
