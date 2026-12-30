//! Signing requests bound to the landing they sign, under ADR 0020 and
//! ADR 0072.
//!
//! A client reads the target and its tip on `origin` with `landing/target`
//! under ADR 0090, so it can name the parent. It starts a landing with
//! `landing/start`, and the daemon builds the commit of ADR 0067 and answers
//! with the [`SigningBinding`] it chose. The
//! daemon then sends `signing/request` with a [`SigningRequestParams`] to the
//! native clients of the tenant, and its JSON-RPC id and `routing.request`
//! are the nonce of the binding. A client that signs answers with a
//! [`SigningResult`] that repeats the binding unchanged, and a client that
//! declines answers with an error. The daemon accepts the first answer for a
//! nonce only, compares its binding with the one it sent, and reports the
//! outcome to the coordinator with `signing/report`. None of these concern a
//! thread, so their envelopes leave `routing.thread` out.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::TenantId;
use crate::repository::RepositoryId;
use crate::task::TaskId;

/// An author or a committer of a landing commit and the moment they put on
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommitPerson {
    pub name: String,
    pub email: String,
    /// Seconds since the Unix epoch.
    pub seconds: i64,
    /// The offset of the person's time zone east of UTC, in seconds.
    pub offset: i32,
}

/// The params of `landing/target`, which reads the branch a landing of the
/// task fast-forwards and its tip on `origin` under ADR 0090.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingTargetParams {
    pub task: TaskId,
    /// The branch to read, as a full ref under `refs/heads/`. Without it
    /// the daemon reads the branch that `HEAD` names on `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// The result of `landing/target`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingTarget {
    /// The branch, as a full ref under `refs/heads/`.
    pub target: String,
    /// The full id of the commit at the tip of the target on `origin`. The
    /// repository of the task holds it once the method answers, so
    /// `landing/start` can take it as the parent.
    pub parent: String,
}

/// The params of `landing/start`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingStartParams {
    pub task: TaskId,
    /// The `tree` of the approved diff, as `workspace/diff` named it.
    pub tree: String,
    /// The branch the landing fast-forwards, as a full ref under
    /// `refs/heads/`.
    pub target: String,
    /// The full id of the commit at the tip of the target, which becomes the
    /// one parent of the landing commit.
    pub parent: String,
    pub author: CommitPerson,
    pub committer: CommitPerson,
    /// The message, written into the commit byte for byte.
    pub message: String,
}

/// What a signing request is bound to. An answer repeats it unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SigningBinding {
    /// 32 lowercase hexadecimal digits the daemon drew at random for this
    /// request alone.
    pub nonce: String,
    pub tenant: TenantId,
    pub repository: RepositoryId,
    pub task: TaskId,
    /// The branch the landing fast-forwards, as a full ref.
    pub target: String,
    /// The full id of the commit the landing expects at the tip of the
    /// target, which is the one parent of the payload.
    pub parent: String,
}

/// The commit header that carries the signature, which git names after the
/// hash of the repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum SignatureHeader {
    /// A SHA-1 repository.
    #[serde(rename = "gpgsig")]
    Gpgsig,
    /// A SHA-256 repository.
    #[serde(rename = "gpgsig-sha256")]
    GpgsigSha256,
}

/// The params of `signing/request`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SigningRequestParams {
    pub binding: SigningBinding,
    /// The header the daemon puts the signature into.
    pub header: SignatureHeader,
    /// The commit without a signature header, which the client parses,
    /// shows and signs byte for byte.
    pub payload: String,
    /// The committer of the payload. The daemon refuses a signature from a
    /// key that has no user ID with this email, so a client can warn before
    /// it signs with such a key.
    pub committer: CommitPerson,
}

/// The result of `signing/request`, from a client that signed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SigningResult {
    /// The binding of the request, unchanged.
    pub binding: SigningBinding,
    /// The ASCII-armored OpenPGP signature over the payload.
    pub signature: String,
}

/// How a signing request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SigningOutcome {
    /// A client returned a signature, and the daemon accepted the answer.
    Signed,
    /// A client declined to sign.
    Declined,
    /// The daemon refused the answer, since its nonce was not pending, its
    /// binding differed from the request, or its signature was malformed.
    Rejected,
}

/// The params of `signing/report`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SigningReport {
    /// The nonce of the request the answer named.
    pub nonce: String,
    pub outcome: SigningOutcome,
    /// Why the daemon rejected the answer, or the message of a decline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn binding() -> SigningBinding {
        SigningBinding {
            nonce: "0123456789abcdef0123456789abcdef".into(),
            tenant: "default".into(),
            repository: "re-1".into(),
            task: "ta-1".into(),
            target: "refs/heads/main".into(),
            parent: "a".repeat(40),
        }
    }

    #[test]
    fn a_request_names_its_header_as_git_does() {
        let request = SigningRequestParams {
            binding: binding(),
            header: SignatureHeader::GpgsigSha256,
            payload: "tree 1\n".into(),
            committer: CommitPerson {
                name: "Reviewer".into(),
                email: "reviewer@example.com".into(),
                seconds: 1_798_000_000,
                offset: 0,
            },
        };
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(wire["header"], "gpgsig-sha256");
        assert_eq!(
            wire["committer"],
            json!({"name": "Reviewer", "email": "reviewer@example.com", "seconds": 1_798_000_000, "offset": 0})
        );
        assert_eq!(
            wire["binding"],
            json!({
                "nonce": "0123456789abcdef0123456789abcdef",
                "tenant": "default",
                "repository": "re-1",
                "task": "ta-1",
                "target": "refs/heads/main",
                "parent": "a".repeat(40),
            })
        );
        assert_eq!(
            serde_json::to_value(SignatureHeader::Gpgsig).unwrap(),
            "gpgsig"
        );
    }

    #[test]
    fn target_params_leave_out_a_missing_target() {
        let params = LandingTargetParams {
            task: "ta-1".into(),
            target: None,
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({"task": "ta-1"})
        );
        let named: LandingTargetParams =
            serde_json::from_value(json!({"task": "ta-1", "target": "refs/heads/dev"})).unwrap();
        assert_eq!(named.target.as_deref(), Some("refs/heads/dev"));
    }

    #[test]
    fn a_report_leaves_out_a_missing_reason() {
        let report = SigningReport {
            nonce: "n".into(),
            outcome: SigningOutcome::Signed,
            reason: None,
        };
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            json!({"nonce": "n", "outcome": "signed"})
        );
        assert!(
            serde_json::from_value::<SigningReport>(json!({"nonce": "n", "outcome": "expired"}))
                .is_err()
        );
    }
}
