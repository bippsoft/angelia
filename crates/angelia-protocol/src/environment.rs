//! The environment a daemon resolves for a task, under ADR 0018, ADR 0061,
//! ADR 0062 and ADR 0066.
//!
//! A client asks the daemon to resolve the environment of a task that has a
//! workspace, and the daemon answers with the [`Environment`] it found. The
//! answer names the source and the variables it sets and unsets, and leaves
//! out their values, which can hold credentials.
//!
//! An `.envrc` runs only when the user approved its content for the
//! repository. An `.envrc` whose SHA-256 the repository has no approval for
//! is refused with [`error_code::ENVRC_UNAPPROVED`](crate::error_code), and
//! the `data` member of the error is the [`EnvrcApprovalRequest`] a client
//! shows. The user approves it with `envrc/approve`, which names the hash the
//! request showed, so an `.envrc` that changed in between is refused again.
//!
//! A workspace without an `.envrc` gets the devShell of its flake under
//! ADR 0062, and the answer then carries a [`FlakeShell`] with what the
//! environment view shows of the build. While the shell builds, the daemon
//! sends `environment/status` with an [`EnvironmentStatus`] to every client
//! of the tenant. A failed build is refused with
//! [`error_code::ENVIRONMENT_REFUSED`](crate::error_code), whose `data` is
//! the [`EnvironmentStatus`] in the `failed` state with the last lines of
//! the build.
//!
//! A workspace with no `.envrc`, no `flake.nix` and no `devenv.nix` gets
//! the devShell of a flake the daemon generates from the repository's
//! `packages` under ADR 0066. The flake lives in the daemon's state
//! directory and never in the workspace. The answer names the source
//! `fallback` and carries a [`FlakeShell`] as for a flake. A workspace whose
//! first source is `devenv.nix` is refused with
//! [`error_code::ENVIRONMENT_REFUSED`](crate::error_code), whose `data` is an
//! [`EnvironmentStatus`] with the source `devenv`, until M2. These methods
//! concern no thread, so their envelopes leave `routing.thread` out.
//!
//! The daemon keeps the last resolution of each task as a
//! [`TaskEnvironment`] under ADR 0078. `environment/list` returns every
//! one it holds, and `environment/changed` carries each new one to every
//! client of the tenant, so an `.envrc` that waits for approval reaches
//! every client and not only the one whose request it answered.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::repository::RepositoryId;
use crate::task::TaskId;

/// Where the environment of a task came from, in the order of ADR 0018.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentSource {
    /// The `.envrc` at the root of the workspace, loaded through
    /// `direnv export json`.
    Envrc,
    /// A devShell of the workspace's flake, built with `nix print-dev-env`.
    Flake,
    /// The devShell of a flake the daemon generated from the repository's
    /// `packages`, for a workspace without Nix.
    Fallback,
    /// The `devenv.nix` at the root of the workspace. Until devenv arrives
    /// in M2, the daemon refuses it with a status in the `failed` state.
    Devenv,
}

/// How far the daemon has come with the devShell of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentState {
    /// The daemon is building the shell, and the agent waits.
    Building,
    /// The shell is ready for the agent.
    Ready,
    /// The build failed, so the agent cannot start.
    Failed,
}

/// What the environment view shows of a devShell the daemon resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlakeShell {
    /// The flake output, such as `devShells.x86_64-linux.default`.
    pub shell: String,
    /// The SHA-256 of `flake.lock` in the workspace, in hexadecimal. It is
    /// absent when the workspace has no lock file, and then nothing is cached.
    /// The generated fallback has no lock file and is cached all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<String>,
    /// Whether `flake.lock` in the workspace differs from the one at the
    /// task base, including a lock file added or removed since then.
    pub lock_drift: bool,
    /// Whether the daemon took the shell from its cache and skipped
    /// evaluation.
    pub cache_hit: bool,
    /// How long the build took in milliseconds. A cache hit reports the
    /// build that filled the cache.
    pub build_ms: u64,
}

/// The params of `environment/status`, and the `data` of the error a failed
/// build or a `devenv.nix` is refused with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvironmentStatus {
    /// The task whose environment builds.
    pub task: TaskId,
    pub source: EnvironmentSource,
    pub state: EnvironmentState,
    /// The flake output the daemon builds, or `devenv.nix` for the source
    /// `devenv`.
    pub shell: String,
    /// The last lines the build printed, oldest first, at most 40 of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
    /// Why the build failed, in the `failed` state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The environment the daemon resolved for a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Environment {
    /// The task whose workspace the environment was resolved in.
    pub task: TaskId,
    /// Where the environment came from.
    pub source: EnvironmentSource,
    /// The names of the variables the environment sets, sorted.
    pub set: Vec<String>,
    /// The names of the variables the environment removes, sorted.
    pub unset: Vec<String>,
    /// The devShell, when the source is `flake` or `fallback`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flake: Option<FlakeShell>,
}

/// How far the last resolution of a task came.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentPhase {
    /// A devShell builds, and the build has not ended yet.
    Building,
    /// The environment resolved, and the agent can start in it.
    Ready,
    /// The `.envrc` waits for the user's approval of its content.
    Approval,
    /// The daemon refused the environment.
    Failed,
}

/// The last resolution of the environment of a task, as the daemon keeps
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskEnvironment {
    /// The task whose workspace the environment was resolved in.
    pub task: TaskId,
    pub phase: EnvironmentPhase,
    /// Where the environment came from. It is absent after a refusal that
    /// names no source, such as an `.envrc` that is not UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<EnvironmentSource>,
    /// The flake output, or `devenv.nix` for the source `devenv`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// The last lines of the build, oldest first, at most 40 of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
    /// Why the daemon refused the environment, in the `failed` phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The `.envrc` that waits for approval, in the `approval` phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<EnvrcApprovalRequest>,
    /// What `environment/resolve` answered, in the `ready` phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
}

/// The params of `environment/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvironmentListParams {}

/// The result of `environment/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvironmentListResult {
    /// The last resolution of each task that has a workspace on the daemon
    /// and was resolved, ordered by task id.
    pub environments: Vec<TaskEnvironment>,
}

/// The params of `environment/resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvironmentResolveParams {
    /// A task that has a workspace on the daemon.
    pub task: TaskId,
    /// Build the devShell again even when the cache holds it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rebuild: bool,
}

/// The `data` member of an [`error_code::ENVRC_UNAPPROVED`](crate::error_code)
/// error, which asks the user to approve an `.envrc`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvrcApprovalRequest {
    /// The task whose workspace holds the `.envrc`.
    pub task: TaskId,
    /// The repository an approval applies to.
    pub repository: RepositoryId,
    /// The absolute path of the `.envrc` on the daemon host.
    pub path: String,
    /// The SHA-256 of the file, as 64 lowercase hexadecimal digits.
    pub sha256: String,
    /// The whole file, which is UTF-8 and at most 64 KiB.
    pub content: String,
}

/// The params of `envrc/approve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvrcApproveParams {
    /// The task whose workspace holds the `.envrc`.
    pub task: TaskId,
    /// The SHA-256 the approval request showed. The daemon refuses it unless
    /// the `.envrc` in the workspace still has this hash.
    pub sha256: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_environment_names_its_source_and_variables() {
        let environment = Environment {
            task: "ta-1".into(),
            source: EnvironmentSource::Envrc,
            set: vec!["FOO".into(), "PATH".into()],
            unset: vec!["EDITOR".into()],
            flake: None,
        };
        let wire =
            json!({"task": "ta-1", "source": "envrc", "set": ["FOO", "PATH"], "unset": ["EDITOR"]});
        assert_eq!(serde_json::to_value(&environment).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<Environment>(wire).unwrap(),
            environment
        );
        assert!(serde_json::from_value::<EnvironmentSource>(json!("nix")).is_err());
    }

    #[test]
    fn a_flake_environment_carries_its_shell() {
        let environment = Environment {
            task: "ta-1".into(),
            source: EnvironmentSource::Flake,
            set: vec!["PATH".into()],
            unset: Vec::new(),
            flake: Some(FlakeShell {
                shell: "devShells.x86_64-linux.default".into(),
                lock: None,
                lock_drift: false,
                cache_hit: true,
                build_ms: 41_000,
            }),
        };
        let wire = json!({
            "task": "ta-1",
            "source": "flake",
            "set": ["PATH"],
            "unset": [],
            "flake": {
                "shell": "devShells.x86_64-linux.default",
                "lock_drift": false,
                "cache_hit": true,
                "build_ms": 41_000,
            },
        });
        assert_eq!(serde_json::to_value(&environment).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<Environment>(wire).unwrap(),
            environment
        );
        assert!(serde_json::from_value::<EnvironmentState>(json!("queued")).is_err());
    }

    #[test]
    fn a_task_environment_waiting_for_approval_carries_the_request() {
        let record = TaskEnvironment {
            task: "ta-1".into(),
            phase: EnvironmentPhase::Approval,
            source: Some(EnvironmentSource::Envrc),
            shell: None,
            log: Vec::new(),
            error: None,
            approval: Some(EnvrcApprovalRequest {
                task: "ta-1".into(),
                repository: "re-1".into(),
                path: "/state/workspaces/ta-1/.envrc".into(),
                sha256: "a".repeat(64),
                content: "use flake\n".into(),
            }),
            environment: None,
        };
        let wire = json!({
            "task": "ta-1",
            "phase": "approval",
            "source": "envrc",
            "approval": {
                "task": "ta-1",
                "repository": "re-1",
                "path": "/state/workspaces/ta-1/.envrc",
                "sha256": "a".repeat(64),
                "content": "use flake\n",
            },
        });
        assert_eq!(serde_json::to_value(&record).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<TaskEnvironment>(wire).unwrap(),
            record
        );
        assert!(serde_json::from_value::<EnvironmentPhase>(json!("queued")).is_err());
    }

    #[test]
    fn resolve_params_leave_out_a_false_rebuild() {
        let params = EnvironmentResolveParams {
            task: "ta-1".into(),
            rebuild: false,
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({"task": "ta-1"})
        );
    }
}
