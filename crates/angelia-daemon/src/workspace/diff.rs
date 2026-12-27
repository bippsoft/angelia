//! The diff of a task workspace against its base, under ADR 0063.
//!
//! The daemon first writes the workspace into a git tree, the tree landing
//! commits. In jj that is the tree of the working-copy commit once the files
//! are snapshotted. In git it is what `git add --all` makes of the files,
//! written through a copy of the worktree's index so the agent's own index
//! stays as it is. Both systems then diff the base against that tree with
//! `git diff-tree`, which reads no porcelain configuration such as an
//! external diff driver.
//!
//! The files come from `--raw`, their counts from `--numstat`, and the hunks
//! from `-p` for the files of one page only. A whitespace option leaves a
//! file out of `--numstat` and `-p` once it has nothing else to show, so a
//! hunk is matched to its file by the `diff --git` line rather than by
//! position. Renames are diffed in a pass of their own with `-M` and every
//! other file with `--no-renames`, so a page pairs the same paths as the
//! full listing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use angelia_protocol::repository::Vcs;
use angelia_protocol::session::FileChangeKind;
use angelia_protocol::workspace::{
    Whitespace, Workspace, WorkspaceDiff, WorkspaceDiffParams, WorkspaceFileChange,
};

use super::{TREE_TIMEOUT, WorkspaceError, Workspaces, check_task, git, jj};
use crate::enroll::EnrollError;
use crate::repository::{RegisterError, Registry, Tools};

/// The files of a page when the request names no limit.
const DEFAULT_LIMIT: u64 = 100;

/// The most files of a page, which bounds the paths on one command line.
const MAX_LIMIT: u64 = 200;

/// How much one page may hold.
#[derive(Clone, Copy)]
struct Budget {
    /// The changed lines git is asked to diff. A file over it alone is
    /// omitted without being diffed.
    lines: u64,
    /// The bytes of the diffs once encoded as JSON strings. A file over it
    /// alone is omitted.
    bytes: usize,
}

/// 8 MiB of diffs keeps a page well under the 16 MiB a message may have at
/// the coordinator.
const BUDGET: Budget = Budget {
    lines: 200_000,
    bytes: 8 * 1024 * 1024,
};

impl Workspaces {
    /// One page of the diff of the workspace of `params.task` against its
    /// base.
    pub async fn diff(
        &self,
        registry: &Registry,
        params: &WorkspaceDiffParams,
    ) -> Result<WorkspaceDiff, WorkspaceError> {
        self.diff_within(registry, params, BUDGET).await
    }

    async fn diff_within(
        &self,
        registry: &Registry,
        params: &WorkspaceDiffParams,
        budget: Budget,
    ) -> Result<WorkspaceDiff, WorkspaceError> {
        let task = &params.task;
        check_task(task)?;
        // A diff only reads, so it holds the lock no longer than the lookup
        // and never waits for a checkout.
        let workspace = self
            .workspaces
            .lock()
            .await
            .iter()
            .find(|known| known.task == *task)
            .cloned()
            .ok_or_else(|| WorkspaceError::Refused(format!("the task {task} has no workspace")))?;
        if !Path::new(&workspace.path).is_dir() {
            return Err(WorkspaceError::Refused(format!(
                "the workspace of task {task} is missing from {}",
                workspace.path
            )));
        }
        let tools = registry.tools();
        let tree = match &params.tree {
            Some(tree) => known_tree(tools, &workspace, tree).await?,
            None => snapshot(tools, &workspace).await?,
        };
        let files = list(tools, &workspace, &tree, params.whitespace).await?;
        page(tools, &workspace, tree, &files, params, budget).await
    }
}

/// Writes the files of the workspace into the git tree that landing
/// commits, and returns the tree's id.
pub(crate) async fn snapshot(
    tools: &Tools,
    workspace: &Workspace,
) -> Result<String, WorkspaceError> {
    let path = workspace.path.as_str();
    match workspace.vcs {
        Vcs::Jj => {
            // Without `--ignore-working-copy`, so the files are snapshotted.
            let template = r#"commit_id ++ " " ++ conflict ++ "\n""#;
            let args = ["-R", path, "log", "--no-graph", "-r", "@", "-T", template];
            let output = jj(tools, &args, TREE_TIMEOUT).await?;
            let unexpected = || RegisterError::Tool {
                tool: "jj",
                message: format!("unexpected output `{output}`"),
            };
            let (commit, conflict) = output.split_once(' ').ok_or_else(unexpected)?;
            match conflict {
                "false" => {}
                "true" => {
                    return Err(WorkspaceError::Refused(format!(
                        "the working-copy commit of task {} holds unresolved conflicts, so it has no tree to review",
                        workspace.task
                    )));
                }
                _ => return Err(unexpected().into()),
            }
            let tree = format!("{commit}^{{tree}}");
            Ok(git(tools, path, &["rev-parse", "--verify", &tree]).await?)
        }
        Vcs::Git => {
            let args = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
            let index = PathBuf::from(git(tools, path, &args).await?);
            let mut name = index.clone().into_os_string();
            name.push(format!(".angelia-{}", uuid::Uuid::now_v7()));
            let scratch = PathBuf::from(name);
            let tree = write_tree(tools, path, &index, &scratch).await;
            let _ = std::fs::remove_file(&scratch);
            tree
        }
    }
}

/// Adds every file of the git worktree at `path` to `scratch`, a copy of its
/// index, and writes the tree. The copy keeps the stat data of the index,
/// so unchanged files are not read again.
async fn write_tree(
    tools: &Tools,
    path: &str,
    index: &Path,
    scratch: &Path,
) -> Result<String, WorkspaceError> {
    match copy_index(index, scratch) {
        Ok(()) => {}
        // A worktree without an index adds every file afresh.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(EnrollError::State {
                path: scratch.to_owned(),
                source,
            }
            .into());
        }
    }
    let env = [("GIT_INDEX_FILE", scratch)];
    let add = ["-C", path, "add", "--all"];
    tools.output_for("git", &add, &env, TREE_TIMEOUT).await?;
    let write = ["-C", path, "write-tree"];
    let tree = tools.output_for("git", &write, &env, TREE_TIMEOUT).await?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

/// Copies the index at `index` to `scratch` with the modification time of
/// the index.
///
/// Git trusts an entry whose stat data matches its file, unless the entry is
/// racy, which is when the file's mtime is not older than the index file's
/// own mtime. A racy entry is hashed, since the file can have been rewritten
/// within the same timestamp tick without its stat data changing. A fresh
/// mtime on the copy would turn every racy entry into a trusted one, and an
/// edit of the same size made in the tick the index was written would be
/// left out of the tree. Keeping the mtime gives `git add` the same view of
/// racy entries that `git status` has of the worktree's own index, whatever
/// the timing. The mtime is read from the handle the content is copied from,
/// so both belong to the same index even while git replaces it.
fn copy_index(index: &Path, scratch: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(index)?;
    let modified = source.metadata()?.modified()?;
    let mut copy = std::fs::File::create_new(scratch)?;
    std::io::copy(&mut source, &mut copy)?;
    copy.set_modified(modified)
}

/// Checks that `tree` is the full id of a tree in the workspace's
/// repository, as an earlier page named it.
async fn known_tree(
    tools: &Tools,
    workspace: &Workspace,
    tree: &str,
) -> Result<String, WorkspaceError> {
    let hex = matches!(tree.len(), 40 | 64)
        && tree
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if hex {
        let kind = git(tools, &workspace.path, &["cat-file", "-t", tree]).await;
        if kind.is_ok_and(|kind| kind == "tree") {
            return Ok(tree.to_owned());
        }
    }
    Err(WorkspaceError::Tree(tree.to_owned()))
}

/// A changed file and what the listing passes know of it.
#[derive(Debug)]
struct File {
    path: String,
    new_path: Option<String>,
    change: FileChangeKind,
    /// The content differs, and not only the mode or the path.
    content: bool,
    added: u64,
    removed: u64,
    binary: bool,
    whitespace_only: bool,
}

impl File {
    fn lines(&self) -> u64 {
        self.added + self.removed
    }

    /// The `diff --git` line git prints for the file.
    fn header(&self) -> String {
        let new = self.new_path.as_deref().unwrap_or(&self.path);
        format!(
            "diff --git {} {}",
            quote("a/", &self.path),
            quote("b/", new)
        )
    }
}

/// `prefix` and `path` as a `diff --git` line names them under
/// `core.quotePath=false`, which quotes a path holding a control
/// character, `"` or `\`.
fn quote(prefix: &str, path: &str) -> String {
    let special = |c: char| c < ' ' || c == '"' || c == '\\' || c == '\x7f';
    if !path.contains(special) {
        return format!("{prefix}{path}");
    }
    let mut quoted = String::from("\"");
    for c in prefix.chars().chain(path.chars()) {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\x07' => quoted.push_str("\\a"),
            '\x08' => quoted.push_str("\\b"),
            '\t' => quoted.push_str("\\t"),
            '\n' => quoted.push_str("\\n"),
            '\x0b' => quoted.push_str("\\v"),
            '\x0c' => quoted.push_str("\\f"),
            '\r' => quoted.push_str("\\r"),
            c if special(c) => quoted.push_str(&format!("\\{:03o}", c as u32)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The option that makes git leave out the whitespace changes `whitespace`
/// names.
fn flag(whitespace: Whitespace) -> Option<&'static str> {
    match whitespace {
        Whitespace::Show => None,
        Whitespace::IgnoreAmount => Some("--ignore-space-change"),
        Whitespace::IgnoreAll => Some("--ignore-all-space"),
    }
}

/// Runs `git diff-tree` in the workspace with `args`, comparing the base
/// with `tree`, and limited to `paths` when there are any.
async fn diff_tree(
    tools: &Tools,
    workspace: &Workspace,
    tree: &str,
    args: &[&str],
    paths: &[&str],
) -> Result<Vec<u8>, WorkspaceError> {
    let mut all = vec![
        "-c",
        "core.quotePath=false",
        "--literal-pathspecs",
        "-C",
        &workspace.path,
        "diff-tree",
        "-r",
        "--no-ext-diff",
        "--no-textconv",
    ];
    all.extend_from_slice(args);
    all.extend_from_slice(&[&workspace.base, tree]);
    if !paths.is_empty() {
        all.push("--");
        all.extend_from_slice(paths);
    }
    Ok(tools.output_for("git", &all, &[], TREE_TIMEOUT).await?)
}

/// Every changed file, sorted by path, with its counts under `whitespace`.
async fn list(
    tools: &Tools,
    workspace: &Workspace,
    tree: &str,
    whitespace: Whitespace,
) -> Result<Vec<File>, WorkspaceError> {
    let raw = diff_tree(tools, workspace, tree, &["-M", "-z", "--raw"], &[]).await?;
    let mut files = parse_raw(&raw, workspace)?;
    let counts = |flag: Option<&'static str>| {
        let mut args = vec!["-M", "-z", "--numstat"];
        args.extend(flag);
        async move {
            let output = diff_tree(tools, workspace, tree, &args, &[]).await?;
            parse_numstat(&output, workspace)
        }
    };
    let counted = counts(flag(whitespace)).await?;
    let ignoring_all = match whitespace {
        Whitespace::IgnoreAll => None,
        _ => Some(counts(flag(Whitespace::IgnoreAll)).await?),
    };
    let ignoring_all = ignoring_all.as_ref().unwrap_or(&counted);
    for file in &mut files {
        let key = file.new_path.clone().unwrap_or_else(|| file.path.clone());
        match counted.get(&key) {
            Some(Some((added, removed))) => (file.added, file.removed) = (*added, *removed),
            Some(None) => file.binary = true,
            // The whitespace option left nothing of the file to count.
            None => {}
        }
        file.whitespace_only = file.change == FileChangeKind::Update
            && file.content
            && !file.binary
            && matches!(ignoring_all.get(&key), None | Some(Some((0, 0))));
    }
    Ok(files)
}

/// Fails unless a path git printed is UTF-8, since the protocol carries
/// paths as text and a reviewer cannot sign a file they cannot see.
fn path_text(bytes: &[u8], workspace: &Workspace) -> Result<String, WorkspaceError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        WorkspaceError::Refused(format!(
            "the changed path `{}` in the workspace of task {} is not UTF-8",
            String::from_utf8_lossy(bytes),
            workspace.task
        ))
    })
}

fn unexpected(message: String) -> WorkspaceError {
    RegisterError::Tool {
        tool: "git",
        message,
    }
    .into()
}

/// Reads the files of `git diff-tree --raw -z`, one record per file of
/// `:<old mode> <new mode> <old id> <new id> <status>` and its paths.
fn parse_raw(output: &[u8], workspace: &Workspace) -> Result<Vec<File>, WorkspaceError> {
    let mut fields = output.split(|&byte| byte == 0);
    let mut files = Vec::new();
    while let Some(meta) = fields.next() {
        if meta.is_empty() {
            continue;
        }
        let meta = String::from_utf8_lossy(meta);
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [_, _, old, new, status] = parts.as_slice() else {
            return Err(unexpected(format!("unexpected raw record `{meta}`")));
        };
        let mut path = || {
            fields
                .next()
                .filter(|path| !path.is_empty())
                .ok_or_else(|| unexpected(format!("no path after `{meta}`")))
                .and_then(|path| path_text(path, workspace))
        };
        let (change, path, new_path) = match status.chars().next() {
            Some('A') => (FileChangeKind::Add, path()?, None),
            Some('D') => (FileChangeKind::Delete, path()?, None),
            Some('M' | 'T') => (FileChangeKind::Update, path()?, None),
            Some('R') => (FileChangeKind::Update, path()?, Some(path()?)),
            _ => return Err(unexpected(format!("unexpected status in `{meta}`"))),
        };
        files.push(File {
            path,
            new_path,
            change,
            content: old != new,
            added: 0,
            removed: 0,
            binary: false,
            whitespace_only: false,
        });
    }
    Ok(files)
}

/// The counts of `git diff-tree --numstat -z` by the path after the change,
/// with `None` for a binary file. A rename prints its counts with an empty
/// path, followed by both paths.
fn parse_numstat(
    output: &[u8],
    workspace: &Workspace,
) -> Result<HashMap<String, Option<(u64, u64)>>, WorkspaceError> {
    let mut fields = output.split(|&byte| byte == 0);
    let mut counts = HashMap::new();
    while let Some(record) = fields.next() {
        if record.is_empty() {
            continue;
        }
        let mut parts = record.splitn(3, |&byte| byte == b'\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            let record = String::from_utf8_lossy(record);
            return Err(unexpected(format!("unexpected numstat record `{record}`")));
        };
        let path = if path.is_empty() {
            // The path before the rename, then the one after it.
            fields.next();
            fields.next().unwrap_or_default()
        } else {
            path
        };
        let count = |text: &[u8]| std::str::from_utf8(text).ok()?.parse::<u64>().ok();
        let count = match (added, removed) {
            (b"-", b"-") => None,
            _ => match (count(added), count(removed)) {
                (Some(added), Some(removed)) => Some((added, removed)),
                _ => {
                    let record = String::from_utf8_lossy(record);
                    return Err(unexpected(format!("unexpected numstat record `{record}`")));
                }
            },
        };
        counts.insert(path_text(path, workspace)?, count);
    }
    Ok(counts)
}

/// Splits the output of `git diff-tree -p` into the hunks of each file, by
/// its `diff --git` line. A change of type prints two parts under one line,
/// and their hunks are joined.
fn parse_patch(output: &[u8], hunks: &mut HashMap<String, String>) {
    let text = String::from_utf8_lossy(output);
    let mut current: Option<&mut String> = None;
    let mut in_hunks = false;
    for line in text.split_inclusive('\n') {
        // A hunk line starts with ` `, `+`, `-` or `\`, so a line that
        // starts with `diff --git ` always begins a file.
        if line.starts_with("diff --git ") {
            let header = line.trim_end_matches('\n').to_owned();
            current = Some(hunks.entry(header).or_default());
            in_hunks = false;
            continue;
        }
        in_hunks |= line.starts_with("@@");
        if in_hunks && let Some(diff) = current.as_deref_mut() {
            diff.push_str(line);
        }
    }
}

/// The page of `files` that `params` asks for.
async fn page(
    tools: &Tools,
    workspace: &Workspace,
    tree: String,
    files: &[File],
    params: &WorkspaceDiffParams,
    budget: Budget,
) -> Result<WorkspaceDiff, WorkspaceError> {
    let total = files.len() as u64;
    let start = params.offset.min(total) as usize;
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;

    // The files that may fit, before their hunks are known.
    let mut lines = 0;
    let mut candidates = Vec::new();
    for file in files[start..].iter().take(limit) {
        if !candidates.is_empty() && lines + file.lines() > budget.lines {
            break;
        }
        lines += file.lines();
        candidates.push(file);
    }

    // A file without counted lines has no hunks to ask for.
    let wanted = |file: &&File| !file.binary && file.lines() > 0 && file.lines() <= budget.lines;
    let (renames, others): (Vec<&File>, Vec<&File>) = candidates
        .iter()
        .copied()
        .filter(wanted)
        .partition(|file| file.new_path.is_some());
    let mut hunks = HashMap::new();
    for (group, renames) in [(others, "--no-renames"), (renames, "-M")] {
        if group.is_empty() {
            continue;
        }
        let paths: Vec<&str> = group
            .iter()
            .flat_map(|file| [Some(file.path.as_str()), file.new_path.as_deref()])
            .flatten()
            .collect();
        let mut args = vec!["-p", "--unified=3", renames];
        args.extend(flag(params.whitespace));
        let output = diff_tree(tools, workspace, &tree, &args, &paths).await?;
        parse_patch(&output, &mut hunks);
    }

    let mut bytes = 0;
    let mut changes = Vec::new();
    for file in candidates {
        let mut omitted = !file.binary && file.lines() > budget.lines;
        let mut diff = if wanted(&file) {
            hunks
                .remove(&file.header())
                .ok_or_else(|| unexpected(format!("no hunks for `{}`", file.header())))?
        } else {
            String::new()
        };
        let mut size = encoded_len(&diff);
        if size > budget.bytes {
            diff = String::new();
            omitted = true;
            size = 0;
        }
        if !changes.is_empty() && bytes + size > budget.bytes {
            break;
        }
        bytes += size;
        changes.push(WorkspaceFileChange {
            path: file.path.clone(),
            change: file.change,
            new_path: file.new_path.clone(),
            diff,
            added: file.added,
            removed: file.removed,
            binary: file.binary,
            whitespace_only: file.whitespace_only,
            omitted,
        });
    }

    let end = (start + changes.len()) as u64;
    Ok(WorkspaceDiff {
        task: workspace.task.clone(),
        base: workspace.base.clone(),
        tree,
        files: total,
        added: files.iter().map(|file| file.added).sum(),
        removed: files.iter().map(|file| file.removed).sum(),
        changes,
        next: (end < total).then_some(end),
    })
}

/// The bytes `text` takes as a JSON string.
fn encoded_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(usize::MAX, |encoded| encoded.len())
}

#[cfg(test)]
mod tests;
