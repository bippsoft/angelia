//! The ref that keeps the files of a git workspace removed with `force`,
//! under ADR 0057.
//!
//! One commit records the workspace's `HEAD` as its first parent and the
//! workspace's files as its tree, ignored files left out. The tree is the
//! one the diff of ADR 0063 shows, written through a copy of the worktree's
//! index, so the index, the branches and the working tree of the repository
//! root and the index of the workspace stay as they were. An earlier ref of
//! the same task becomes the second parent, so a second removal keeps the
//! first one.

use angelia_protocol::workspace::Workspace;

use super::{WorkspaceError, diff, git};
use crate::repository::Tools;

/// The namespace of the refs, each followed by its task id.
pub const PREFIX: &str = "refs/angelia/removed/";

/// The identity of the commit, which holds the agent's files and is written
/// by the daemon whatever identity the user configured.
const IDENTITY: [&str; 4] = [
    "-c",
    "user.name=Angelia",
    "-c",
    "user.email=angelia@localhost",
];

/// Writes the commit for the git workspace `workspace` under
/// `refs/angelia/removed/<task>` and returns its id.
pub(super) async fn keep(tools: &Tools, workspace: &Workspace) -> Result<String, WorkspaceError> {
    let path = workspace.path.as_str();
    let tree = diff::snapshot(tools, workspace).await?;
    let head = git(tools, path, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;

    let reference = format!("{PREFIX}{}", workspace.task);
    // The pattern also matches refs below the name, so only the exact name
    // counts.
    let format = "--format=%(objectname) %(refname)";
    let listed = git(tools, path, &["for-each-ref", format, &reference]).await?;
    let earlier = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, name)| *name == reference)
        .map_or("", |(id, _)| id)
        .to_owned();
    let subject = format!("Keep the files of task {} at its removal.", workspace.task);
    let body = format!("The workspace started from {}.", workspace.base);
    let mut args = IDENTITY.to_vec();
    args.extend([
        "commit-tree",
        "--no-gpg-sign",
        &tree,
        "-p",
        &head,
        "-m",
        &subject,
        "-m",
        &body,
    ]);
    if !earlier.is_empty() {
        args.extend(["-p", &earlier]);
    }
    let commit = git(tools, path, &args).await?;
    // The old value makes the update fail if another writer moved the ref
    // since it was read, and an empty one requires that it does not exist.
    let update = ["update-ref", "-m", &subject, &reference, &commit, &earlier];
    git(tools, path, &update).await?;
    Ok(commit)
}
