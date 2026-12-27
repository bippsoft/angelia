//! The environment a daemon resolves for a task, under ADR 0018 and
//! ADR 0061.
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
//! These methods concern no thread, so their envelopes leave
//! `routing.thread` out.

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
}

/// The params of `environment/resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvironmentResolveParams {
    /// A task that has a workspace on the daemon.
    pub task: TaskId,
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
}
