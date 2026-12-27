//! The repositories registered on a daemon, under ADR 0017 and ADR 0055.
//!
//! A client registers a repository by its path on the daemon host, and the
//! daemon answers with the [`Repository`] it detected. The daemon holds the
//! registry, since it is the source of truth for workspace state under
//! ADR 0008. These methods concern no thread, so their envelopes leave
//! `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::envelope::string_id;

string_id! {
    /// A repository registered on one daemon, which that daemon names.
    RepositoryId
}

/// The version control a registered repository uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Vcs {
    /// A jj repository colocated with git, so `git` works in it as well.
    /// The daemon refuses a jj repository that is not colocated.
    Jj,
    /// A git repository without jj.
    Git,
}

/// A repository registered on a daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Repository {
    /// The daemon's id for the repository. Registering the same path again
    /// keeps it.
    pub id: RepositoryId,
    /// The absolute path of the repository root on the daemon host, with
    /// symbolic links resolved.
    pub path: String,
    /// The version control the daemon detected at registration.
    pub vcs: Vcs,
    /// The devShell of the repository's flake that task environments use,
    /// in place of `default`. It is the project configuration of ADR 0018.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// The nixpkgs attribute paths, such as `python3` or
    /// `python3Packages.requests`, that the generated fallback flake of
    /// ADR 0066 puts in the shell of a workspace without Nix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

/// The params of `repository/register`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryRegisterParams {
    /// The absolute path of the repository root on the daemon host.
    pub path: String,
    /// The devShell of the repository's flake that task environments use,
    /// in place of `default`. A name starts with a letter or `_` and holds
    /// only ASCII letters, digits, `_`, `-` and `'`. Registering again
    /// replaces it, so a registration without it returns to `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// The nixpkgs attribute paths the generated fallback flake puts in the
    /// shell of a workspace without Nix. Each is one or more names joined by
    /// `.`, and a name holds only ASCII letters, digits, `_`, `-`, `+` and
    /// `'`. Registering again replaces the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

/// The params of `repository/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryListParams {}

/// The result of `repository/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryListResult {
    /// Every repository registered on the daemon, in the order registered.
    pub repositories: Vec<Repository>,
}

/// The `data` of a [`REPOSITORY_REFUSED`](crate::error_code::REPOSITORY_REFUSED)
/// error.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryRefusedData {
    /// A shell command that fixes the refusal, such as the one that enables
    /// colocation in a jj repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_repository_serializes_with_its_vcs_in_snake_case() {
        let repository = Repository {
            id: "re-1".into(),
            path: "/srv/app".into(),
            vcs: Vcs::Jj,
            shell: None,
            packages: Vec::new(),
        };
        let value = serde_json::to_value(&repository).unwrap();
        assert_eq!(
            value,
            json!({"id": "re-1", "path": "/srv/app", "vcs": "jj"})
        );
        assert_eq!(
            serde_json::from_value::<Repository>(value).unwrap(),
            repository
        );
        assert!(serde_json::from_value::<Vcs>(json!("hg")).is_err());
    }

    #[test]
    fn refused_data_leaves_out_a_missing_command() {
        assert_eq!(
            serde_json::to_value(RepositoryRefusedData::default()).unwrap(),
            json!({})
        );
    }
}
