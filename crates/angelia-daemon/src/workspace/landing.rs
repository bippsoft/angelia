//! The commit a landing signs, under ADR 0020 and ADR 0067.
//!
//! A landing squashes the task into one commit whose only parent is the tip
//! of the target branch. Its tree starts from the tree of the approved diff
//! of ADR 0063, so a change the agent makes after the review does not land.
//! When the tip is still the base, that tree lands as it is. When the target
//! moved, every path the task changed keeps what the approved tree holds and
//! every other path keeps what the tip holds, and a path changed on both
//! sides refuses the landing. The commit then introduces exactly the
//! reviewed changes on top of the tip.
//!
//! `gix-object` serializes the commit. The payload is the commit without a
//! signature header, and the signature goes into `gpgsig` in a SHA-1
//! repository and into `gpgsig-sha256` in a SHA-256 one. The same inputs
//! give the same bytes, since every time and identity is an input.

use std::collections::BTreeSet;
use std::path::PathBuf;

use angelia_protocol::task::TaskId;
use angelia_protocol::workspace::Workspace;
use gix_object::WriteTo as _;

use super::{TREE_TIMEOUT, WorkspaceError, Workspaces, check_task, diff, git};
use crate::enroll::EnrollError;
use crate::repository::{RegisterError, Registry, Tools};

/// An author or committer and the moment they put on the commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    /// Seconds since the Unix epoch.
    pub seconds: i64,
    /// The offset of the person's time zone east of UTC, in seconds.
    pub offset: i32,
}

/// What a landing commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandingParams {
    pub task: TaskId,
    /// The `tree` of the approved diff, as `workspace/diff` named it.
    pub tree: String,
    /// The full id of the commit at the tip of the target branch.
    pub parent: String,
    pub author: Person,
    pub committer: Person,
    /// The message, written into the commit byte for byte.
    pub message: String,
}

/// The header that carries the signature, which git names after the hash
/// of the repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureHeader {
    Gpgsig,
    GpgsigSha256,
}

impl SignatureHeader {
    pub fn name(self) -> &'static str {
        match self {
            SignatureHeader::Gpgsig => "gpgsig",
            SignatureHeader::GpgsigSha256 => "gpgsig-sha256",
        }
    }
}

/// The unsigned landing commit and the bytes a signer signs.
#[derive(Clone, Debug)]
pub struct LandingCommit {
    commit: gix_object::Commit,
    pub header: SignatureHeader,
    /// The serialized commit without a signature header.
    pub payload: Vec<u8>,
}

impl LandingCommit {
    /// The id of the tree the commit lands.
    pub fn tree(&self) -> String {
        self.commit.tree.to_string()
    }

    /// The id of the one parent.
    pub fn parent(&self) -> String {
        self.commit.parents[0].to_string()
    }

    /// The first line of the message, which titles the pull request.
    pub fn summary(&self) -> String {
        let message = self.commit.message.to_string();
        message.lines().next().unwrap_or_default().trim().to_owned()
    }

    /// The commit with the armored `signature` in its signature header, as
    /// the bytes of a git object. One final newline of the signature is
    /// dropped, since the header ends at the line break that follows it.
    pub fn signed(&self, signature: &str) -> Result<Vec<u8>, WorkspaceError> {
        let signature = signature.strip_suffix('\n').unwrap_or(signature);
        if signature.trim().is_empty() || signature.contains('\r') {
            return Err(WorkspaceError::Refused(
                "the signature is empty or holds a carriage return".to_owned(),
            ));
        }
        let mut commit = self.commit.clone();
        commit
            .extra_headers
            .push((self.header.name().into(), signature.into()));
        serialize(&commit)
    }
}

impl Workspaces {
    /// Builds the landing commit of the task `params.task`.
    pub async fn landing(
        &self,
        registry: &Registry,
        params: &LandingParams,
    ) -> Result<LandingCommit, WorkspaceError> {
        check_task(&params.task)?;
        let workspace = self.present(&params.task).await?;
        let tools = registry.tools();
        let tree = diff::known_tree(tools, &workspace, &params.tree).await?;
        let parent = known_commit(tools, &workspace, &params.parent).await?;
        let format = git(
            tools,
            &workspace.path,
            &["rev-parse", "--show-object-format"],
        )
        .await?;
        let header = match format.as_str() {
            "sha1" => SignatureHeader::Gpgsig,
            "sha256" => SignatureHeader::GpgsigSha256,
            _ => return Err(unexpected(format!("unexpected object format `{format}`"))),
        };
        let landed = if parent == workspace.base {
            tree
        } else {
            onto(tools, &workspace, &tree, &parent).await?
        };
        build(header, &landed, &parent, params)
    }
}

/// Serializes the commit of `params` with `tree` and `parent`.
fn build(
    header: SignatureHeader,
    tree: &str,
    parent: &str,
    params: &LandingParams,
) -> Result<LandingCommit, WorkspaceError> {
    let commit = gix_object::Commit {
        tree: object_id(tree)?,
        parents: [object_id(parent)?].into_iter().collect(),
        author: signature(&params.author),
        committer: signature(&params.committer),
        encoding: None,
        message: params.message.as_str().into(),
        extra_headers: Vec::new(),
    };
    let payload = serialize(&commit)?;
    Ok(LandingCommit {
        commit,
        header,
        payload,
    })
}

fn signature(person: &Person) -> gix_actor::Signature {
    gix_actor::Signature {
        name: person.name.as_str().into(),
        email: person.email.as_str().into(),
        time: gix_date::Time::new(person.seconds, person.offset),
    }
}

/// The bytes of `commit` as a git object, which fails for a name or an
/// email that cannot stand in a commit header.
fn serialize(commit: &gix_object::Commit) -> Result<Vec<u8>, WorkspaceError> {
    let mut bytes = Vec::new();
    commit.write_to(&mut bytes).map_err(|error| {
        WorkspaceError::Refused(format!("the landing commit cannot be written: {error}"))
    })?;
    Ok(bytes)
}

fn object_id(hex: &str) -> Result<gix_hash::ObjectId, WorkspaceError> {
    gix_hash::ObjectId::from_hex(hex.as_bytes())
        .map_err(|error| unexpected(format!("`{hex}` is no object id: {error}")))
}

fn unexpected(message: String) -> WorkspaceError {
    RegisterError::Tool {
        tool: "git",
        message,
    }
    .into()
}

/// Checks that `commit` is the full id of a commit in the workspace's
/// repository.
async fn known_commit(
    tools: &Tools,
    workspace: &Workspace,
    commit: &str,
) -> Result<String, WorkspaceError> {
    if diff::full_hex(commit) {
        let kind = git(tools, &workspace.path, &["cat-file", "-t", commit]).await;
        if kind.is_ok_and(|kind| kind == "commit") {
            return Ok(commit.to_owned());
        }
    }
    Err(WorkspaceError::Commit(commit.to_owned()))
}

/// The tree of `parent` with the changes from the base to `tree` applied.
///
/// A three-way `git read-tree` into a scratch index resolves each path that
/// only one side changed, or both sides changed alike, and leaves every
/// other path unmerged. No file content is merged.
async fn onto(
    tools: &Tools,
    workspace: &Workspace,
    tree: &str,
    parent: &str,
) -> Result<String, WorkspaceError> {
    let path = workspace.path.as_str();
    let args = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
    let mut name = PathBuf::from(git(tools, path, &args).await?).into_os_string();
    name.push(format!(".angelia-landing-{}", uuid::Uuid::now_v7()));
    let scratch = PathBuf::from(name);
    let merged = merge(tools, workspace, tree, parent, &scratch).await;
    match std::fs::remove_file(&scratch) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(EnrollError::State {
                path: scratch,
                source: error,
            }
            .into());
        }
        _ => {}
    }
    let landed = merged?;

    // The landed tree holds the approved version of every path the task
    // changed and the tip's version of every other path.
    let task = changed(tools, workspace, &workspace.base, tree).await?;
    let unlike_review = changed(tools, workspace, tree, &landed).await?;
    let from_tip = changed(tools, workspace, parent, &landed).await?;
    if !unlike_review.is_disjoint(&task) || !from_tip.is_subset(&task) {
        return Err(unexpected(format!(
            "the tree {landed} built for task {} differs from the approved tree {tree} on the tip {parent}",
            workspace.task
        )));
    }
    Ok(landed)
}

/// Merges `tree` onto `parent` from the base in the index at `scratch` and
/// writes the tree.
async fn merge(
    tools: &Tools,
    workspace: &Workspace,
    tree: &str,
    parent: &str,
    scratch: &std::path::Path,
) -> Result<String, WorkspaceError> {
    let path = workspace.path.as_str();
    let env = [("GIT_INDEX_FILE", scratch)];
    let read = [
        "-C",
        path,
        "read-tree",
        "-i",
        "-m",
        "--aggressive",
        &workspace.base,
        parent,
        tree,
    ];
    let refused = |message: String| {
        WorkspaceError::Refused(format!(
            "the task {} cannot land on {parent}, since {message}, so its workspace has to move onto the tip and be reviewed again",
            workspace.task
        ))
    };
    if let Err(error) = tools.output_for("git", &read, &env, TREE_TIMEOUT).await {
        return Err(refused(format!("`git read-tree` failed: {error}")));
    }
    let unmerged = ["-C", path, "ls-files", "-u", "-z"];
    let listed = tools
        .output_for("git", &unmerged, &env, TREE_TIMEOUT)
        .await?;
    let paths: BTreeSet<String> = listed
        .split(|&byte| byte == 0)
        .filter_map(|record| record.splitn(2, |&byte| byte == b'\t').nth(1))
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    if !paths.is_empty() {
        let paths: Vec<String> = paths.into_iter().collect();
        return Err(refused(format!(
            "the target changed {} since the base as well",
            paths.join(", ")
        )));
    }
    let write = ["-C", path, "write-tree"];
    let tree = tools.output_for("git", &write, &env, TREE_TIMEOUT).await?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

/// The paths whose entries differ between the trees of `from` and `to`.
async fn changed(
    tools: &Tools,
    workspace: &Workspace,
    from: &str,
    to: &str,
) -> Result<BTreeSet<Vec<u8>>, WorkspaceError> {
    let args = [
        "-C",
        &workspace.path,
        "diff-tree",
        "-r",
        "-z",
        "--no-renames",
        "--name-only",
        from,
        to,
    ];
    let output = tools.output_for("git", &args, &[], TREE_TIMEOUT).await?;
    Ok(output
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

#[cfg(test)]
mod tests;
