//! Diffs of workspaces in temporary repositories made with the `jj` and
//! `git` on `PATH`, with the temporary directory as the home directory.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use angelia_protocol::error_code;
use angelia_protocol::repository::Repository;
use angelia_protocol::task::TaskId;

use super::*;
use crate::repository::tests::TempDir;

const GIT_USER: &str = "[user]\n\tname = Test\n\temail = test@example.com\n";
const JJ_USER: &str = "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n";

/// A file name git quotes in a `diff --git` line.
const QUOTED: &str = "tab\there \"quoted\" back\\slash.txt";

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct Fixture {
    temp: TempDir,
    registry: Registry,
    workspaces: Workspaces,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new();
        let config = temp.dir(".config/jj");
        std::fs::write(temp.0.join(".gitconfig"), GIT_USER).unwrap();
        std::fs::write(config.join("config.toml"), JJ_USER).unwrap();
        let state = temp.0.join("state");
        let tools = Tools {
            home: Some(temp.0.clone()),
            ..Tools::default()
        };
        Self {
            registry: Registry::load(&state, tools).unwrap(),
            workspaces: Workspaces::load(&state).unwrap(),
            temp,
        }
    }

    /// Runs `program` with `args` in `dir` and returns its standard output.
    fn run(&self, dir: &Path, program: &str, args: &[&str]) -> String {
        let output = Command::new(program)
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.temp.0)
            .env("XDG_CONFIG_HOME", self.temp.0.join(".config"))
            .env_remove("JJ_CONFIG")
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A registered repository named `name` whose first commit holds
    /// `files`.
    fn repository(&self, name: &str, vcs: Vcs, files: &[(&str, &[u8])]) -> Repository {
        let dir = self.temp.dir(name);
        for (path, contents) in files {
            write(&dir, path, contents);
        }
        match vcs {
            Vcs::Jj => {
                self.run(&dir, "jj", &["git", "init", "--colocate"]);
                self.run(&dir, "jj", &["commit", "-m", "one"]);
            }
            Vcs::Git => {
                self.run(&dir, "git", &["init", "-q"]);
                self.run(&dir, "git", &["add", "--all"]);
                self.run(&dir, "git", &["commit", "-q", "-m", "one"]);
            }
        }
        block_on(self.registry.register(dir.to_str().unwrap(), None)).unwrap()
    }

    /// The workspace of `task`, as a path.
    fn create(&self, task: &str, repository: &Repository) -> PathBuf {
        let workspace = block_on(self.workspaces.create(
            &self.registry,
            &task.into(),
            &repository.id,
        ))
        .unwrap();
        PathBuf::from(workspace.path)
    }

    fn diff(&self, params: WorkspaceDiffParams) -> Result<WorkspaceDiff, WorkspaceError> {
        self.diff_within(params, BUDGET)
    }

    fn diff_within(
        &self,
        params: WorkspaceDiffParams,
        budget: Budget,
    ) -> Result<WorkspaceDiff, WorkspaceError> {
        block_on(self.workspaces.diff_within(&self.registry, &params, budget))
    }
}

fn write(dir: &Path, path: &str, contents: &[u8]) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// The params for the first page of the diff of `task`.
fn params(task: &str) -> WorkspaceDiffParams {
    WorkspaceDiffParams {
        task: TaskId::from(task),
        tree: None,
        offset: 0,
        limit: None,
        whitespace: Whitespace::Show,
    }
}

/// The change to the file whose path, or new path, is `path`.
fn file<'a>(diff: &'a WorkspaceDiff, path: &str) -> &'a WorkspaceFileChange {
    diff.changes
        .iter()
        .find(|change| change.new_path.as_deref().unwrap_or(&change.path) == path)
        .unwrap_or_else(|| panic!("no change to {path} in {diff:#?}"))
}

fn paths(diff: &WorkspaceDiff) -> Vec<&str> {
    diff.changes
        .iter()
        .map(|change| change.new_path.as_deref().unwrap_or(&change.path))
        .collect()
}

fn code(result: Result<WorkspaceDiff, WorkspaceError>) -> i64 {
    result.unwrap_err().to_error_object().code
}

const EIGHT: &[u8] = b"a\nb\nc\nd\ne\nf\ng\nh\n";

#[test]
fn a_git_diff_holds_every_kind_of_change_in_the_tree_landing_commits() {
    let fixture = Fixture::new();
    let lib = fixture.repository(
        "lib",
        Vcs::Git,
        &[
            ("README", b"one\n"),
            ("old.txt", EIGHT),
            ("gone.txt", b"gone\n"),
            ("spaces.txt", b"keep this\n"),
            ("image.bin", b"\0\x01\x02"),
            ("run.sh", b"echo\n"),
            (".gitignore", b"*.log\n"),
        ],
    );
    let path = fixture.create("ta-1", &lib);

    // A commit after the base, then changes the agent has not committed.
    fixture.run(&path, "git", &["mv", "old.txt", "new.txt"]);
    write(&path, "new.txt", b"a\nb\nc\nd\ne\nf\ng\nH\n");
    fixture.run(&path, "git", &["commit", "-q", "-am", "rename"]);
    write(&path, "README", b"two\n");
    fixture.run(&path, "git", &["add", "README"]);
    std::fs::remove_file(path.join("gone.txt")).unwrap();
    write(&path, "spaces.txt", b"keep  this\n");
    write(&path, "image.bin", b"\0\x03");
    let script = path.join("run.sh");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(&path, QUOTED, b"new\n");
    write(&path, "dir/added.txt", b"one\ntwo\n");
    write(&path, "debug.log", b"ignored\n");
    let status = fixture.run(&path, "git", &["status", "--porcelain"]);

    let diff = fixture.diff(params("ta-1")).unwrap();
    let base = fixture.run(&path, "git", &["rev-parse", "HEAD~1"]);
    assert_eq!(diff.base, base);
    assert_eq!(diff.task.as_str(), "ta-1");
    // The agent's index and files are as they were.
    assert_eq!(
        fixture.run(&path, "git", &["status", "--porcelain"]),
        status
    );

    assert_eq!(
        paths(&diff),
        [
            "README",
            "dir/added.txt",
            "gone.txt",
            "image.bin",
            "new.txt",
            "run.sh",
            "spaces.txt",
            QUOTED,
        ]
    );
    assert_eq!(diff.files, 8);
    assert_eq!((diff.added, diff.removed), (6, 4));
    assert_eq!(diff.next, None);

    let readme = file(&diff, "README");
    assert_eq!(readme.change, FileChangeKind::Update);
    assert_eq!(readme.diff, "@@ -1 +1 @@\n-one\n+two\n");
    assert_eq!((readme.added, readme.removed), (1, 1));
    assert!(!readme.whitespace_only && !readme.binary && !readme.omitted);

    let added = file(&diff, "dir/added.txt");
    assert_eq!(added.change, FileChangeKind::Add);
    assert_eq!(added.diff, "@@ -0,0 +1,2 @@\n+one\n+two\n");

    let gone = file(&diff, "gone.txt");
    assert_eq!(gone.change, FileChangeKind::Delete);
    assert_eq!(gone.diff, "@@ -1 +0,0 @@\n-gone\n");

    let image = file(&diff, "image.bin");
    assert!(image.binary);
    assert_eq!(
        (image.diff.as_str(), image.added, image.removed),
        ("", 0, 0)
    );

    let renamed = file(&diff, "new.txt");
    assert_eq!(renamed.path, "old.txt");
    assert_eq!(renamed.change, FileChangeKind::Update);
    assert!(renamed.diff.starts_with("@@ -5,4 +5,4 @@"), "{renamed:?}");
    assert!(renamed.diff.ends_with("-h\n+H\n"), "{renamed:?}");

    // A change of mode alone has no hunks.
    let script = file(&diff, "run.sh");
    assert_eq!(
        (script.diff.as_str(), script.added, script.removed),
        ("", 0, 0)
    );
    assert!(!script.whitespace_only);

    let spaces = file(&diff, "spaces.txt");
    assert!(spaces.whitespace_only);
    assert_eq!(spaces.diff, "@@ -1 +1 @@\n-keep this\n+keep  this\n");

    assert_eq!(file(&diff, QUOTED).diff, "@@ -0,0 +1 @@\n+new\n");

    // Landing commits every file the agent left, which is this tree.
    fixture.run(&path, "git", &["add", "--all"]);
    assert_eq!(fixture.run(&path, "git", &["write-tree"]), diff.tree);
    // No copy of the index is left behind.
    let index = fixture.run(
        &path,
        "git",
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let dir = Path::new(&index).parent().unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(!name.to_string_lossy().contains("angelia"), "{name:?}");
    }
}

#[test]
fn a_jj_diff_snapshots_the_working_copy_into_the_tree_landing_commits() {
    let fixture = Fixture::new();
    let app = fixture.repository(
        "app",
        Vcs::Jj,
        &[
            ("README", b"one\n"),
            ("old.txt", EIGHT),
            ("image.bin", b"\0\x01"),
        ],
    );
    let path = fixture.create("ta-1", &app);
    let base = fixture.run(Path::new(&app.path), "git", &["rev-parse", "HEAD"]);

    write(&path, "README", b"two\n");
    fixture.run(&path, "jj", &["commit", "-m", "readme"]);
    std::fs::rename(path.join("old.txt"), path.join("new.txt")).unwrap();
    write(&path, "image.bin", b"\0\x02");
    write(&path, "added.txt", b"added\n");

    let diff = fixture.diff(params("ta-1")).unwrap();
    assert_eq!(diff.base, base);
    assert_eq!(
        paths(&diff),
        ["README", "added.txt", "image.bin", "new.txt"]
    );
    assert_eq!(file(&diff, "README").diff, "@@ -1 +1 @@\n-one\n+two\n");
    assert_eq!(file(&diff, "added.txt").change, FileChangeKind::Add);
    assert!(file(&diff, "image.bin").binary);
    let renamed = file(&diff, "new.txt");
    assert_eq!(renamed.path, "old.txt");
    assert_eq!((renamed.diff.as_str(), renamed.added), ("", 0));

    // The snapshot is the working-copy commit, so committing it keeps
    // the tree that the diff named.
    fixture.run(&path, "jj", &["commit", "-m", "rest"]);
    let commit = fixture.run(
        &path,
        "jj",
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    );
    let tree = format!("{commit}^{{tree}}");
    assert_eq!(fixture.run(&path, "git", &["rev-parse", &tree]), diff.tree);
}

#[test]
fn a_jj_workspace_with_conflicts_has_no_diff() {
    let fixture = Fixture::new();
    let app = fixture.repository("app", Vcs::Jj, &[("README", b"one\n")]);
    let path = fixture.create("ta-1", &app);
    let base = fixture.run(Path::new(&app.path), "git", &["rev-parse", "HEAD"]);
    let change = |text: &[u8]| {
        write(&path, "README", text);
        fixture.run(&path, "jj", &["commit", "-m", "side"]);
        fixture.run(
            &path,
            "jj",
            &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
        )
    };
    let left = change(b"left\n");
    fixture.run(&path, "jj", &["new", &base]);
    let right = change(b"right\n");
    fixture.run(&path, "jj", &["new", &left, &right]);

    let error = fixture.diff(params("ta-1")).unwrap_err();
    assert_eq!(error.to_error_object().code, error_code::WORKSPACE_REFUSED);
    assert!(
        error.to_string().contains("unresolved conflicts"),
        "{error}"
    );
}

#[test]
fn pages_follow_one_tree_and_stay_within_the_budget() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, &[("README", b"one\n")]);
    let path = fixture.create("ta-1", &lib);
    for name in ["a", "b", "c", "d", "e"] {
        write(&path, name, format!("{name}\n").as_bytes());
    }

    let first = fixture
        .diff(WorkspaceDiffParams {
            limit: Some(2),
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!(paths(&first), ["a", "b"]);
    assert_eq!((first.files, first.added, first.next), (5, 5, Some(2)));

    // A later page of the same tree ignores what changed since.
    write(&path, "f", b"f\n");
    let second = fixture
        .diff(WorkspaceDiffParams {
            tree: Some(first.tree.clone()),
            offset: 2,
            limit: Some(2),
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!(paths(&second), ["c", "d"]);
    assert_eq!((second.files, second.next), (5, Some(4)));
    assert_eq!(second.tree, first.tree);
    let fresh = fixture.diff(params("ta-1")).unwrap();
    assert_eq!(fresh.files, 6);
    assert_ne!(fresh.tree, first.tree);

    let past = fixture
        .diff(WorkspaceDiffParams {
            offset: 10,
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!((past.changes.len(), past.files, past.next), (0, 6, None));
    // A limit of zero counts as one.
    let one = fixture
        .diff(WorkspaceDiffParams {
            limit: Some(0),
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!(paths(&one), ["a"]);

    // A diff over the byte budget leaves the page with one file each.
    let small = Budget {
        lines: 1_000,
        bytes: 30,
    };
    let page = fixture.diff_within(params("ta-1"), small).unwrap();
    assert_eq!((paths(&page), page.next), (vec!["a"], Some(1)));
    assert_eq!(page.changes[0].diff, "@@ -0,0 +1 @@\n+a\n");

    // A file over the line or byte budget on its own is omitted.
    write(&path, "a", b"1\n2\n3\n4\n");
    let few_lines = Budget {
        lines: 3,
        bytes: 1 << 20,
    };
    let page = fixture.diff_within(params("ta-1"), few_lines).unwrap();
    assert_eq!((paths(&page), page.next), (vec!["a"], Some(1)));
    let a = &page.changes[0];
    assert!(a.omitted);
    assert_eq!((a.diff.as_str(), a.added), ("", 4));
    let few_bytes = Budget {
        lines: 1_000,
        bytes: 10,
    };
    let page = fixture.diff_within(params("ta-1"), few_bytes).unwrap();
    assert!(page.changes.iter().all(|change| change.omitted));
    assert_eq!(page.next, None);
}

#[test]
fn whitespace_options_leave_out_whitespace_changes() {
    let fixture = Fixture::new();
    let lib = fixture.repository(
        "lib",
        Vcs::Git,
        &[
            ("amount.txt", b"a b\n"),
            ("all.txt", b"ab\n"),
            ("real.txt", b"x\n"),
        ],
    );
    let path = fixture.create("ta-1", &lib);
    write(&path, "amount.txt", b"a  b\n");
    write(&path, "all.txt", b"a b\n");
    write(&path, "real.txt", b"y\n");

    let shown = fixture.diff(params("ta-1")).unwrap();
    assert_eq!((shown.added, shown.removed), (3, 3));
    assert!(file(&shown, "amount.txt").whitespace_only);
    assert!(file(&shown, "all.txt").whitespace_only);
    assert!(!file(&shown, "real.txt").whitespace_only);
    assert_eq!(file(&shown, "all.txt").diff, "@@ -1 +1 @@\n-ab\n+a b\n");

    let amount = fixture
        .diff(WorkspaceDiffParams {
            whitespace: Whitespace::IgnoreAmount,
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!(amount.files, 3);
    assert_eq!((amount.added, amount.removed), (2, 2));
    let ignored = file(&amount, "amount.txt");
    assert_eq!((ignored.diff.as_str(), ignored.added), ("", 0));
    assert!(ignored.whitespace_only);
    assert_eq!(file(&amount, "all.txt").added, 1);

    let all = fixture
        .diff(WorkspaceDiffParams {
            whitespace: Whitespace::IgnoreAll,
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!(paths(&all), ["all.txt", "amount.txt", "real.txt"]);
    assert_eq!((all.added, all.removed), (1, 1));
    assert_eq!(file(&all, "all.txt").diff, "");
    assert_eq!(file(&all, "real.txt").diff, "@@ -1 +1 @@\n-x\n+y\n");
    // The tree is the same whatever the option.
    assert_eq!(all.tree, shown.tree);
}

/// An edit of the same size made in the tick the index was written is in
/// the tree. The index, the entry and the edited file all carry one whole
/// second as their mtime, and the repository stops trusting ctime, so the
/// entry's stat data matches the edited file whatever the timing and only
/// git's racy-entry check can find the edit.
#[test]
fn an_edit_in_the_tick_of_the_index_is_snapshotted() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, &[("real.txt", b"x\n")]);
    let path = fixture.create("ta-1", &lib);
    let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let touch = |file: &Path| {
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(tick).unwrap();
    };
    fixture.run(&path, "git", &["config", "core.trustctime", "false"]);
    touch(&path.join("real.txt"));
    fixture.run(&path, "git", &["update-index", "--refresh"]);
    write(&path, "real.txt", b"y\n");
    touch(&path.join("real.txt"));
    let args = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
    touch(Path::new(&fixture.run(&path, "git", &args)));

    let diff = fixture.diff(params("ta-1")).unwrap();
    assert_eq!(paths(&diff), ["real.txt"]);
    assert_eq!(file(&diff, "real.txt").diff, "@@ -1 +1 @@\n-x\n+y\n");
}

#[test]
fn requests_without_a_workspace_or_with_an_unknown_tree_are_refused() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, &[("README", b"one\n")]);
    assert_eq!(
        code(fixture.diff(params("ta-1"))),
        error_code::WORKSPACE_REFUSED
    );
    assert_eq!(
        code(fixture.diff(params("../a"))),
        error_code::INVALID_PARAMS
    );

    let path = fixture.create("ta-1", &lib);
    let head = fixture.run(&path, "git", &["rev-parse", "HEAD"]);
    let missing = "0".repeat(40);
    for tree in ["main", "--output=x", &missing, &head] {
        let result = fixture.diff(WorkspaceDiffParams {
            tree: Some(tree.to_owned()),
            ..params("ta-1")
        });
        assert_eq!(code(result), error_code::INVALID_PARAMS, "{tree}");
    }
    let tree = fixture.run(&path, "git", &["rev-parse", "HEAD^{tree}"]);
    let unchanged = fixture
        .diff(WorkspaceDiffParams {
            tree: Some(tree),
            ..params("ta-1")
        })
        .unwrap();
    assert_eq!((unchanged.files, unchanged.changes.len()), (0, 0));
}

#[test]
fn quoting_matches_the_paths_git_quotes() {
    assert_eq!(quote("a/", "src/lib.rs"), "a/src/lib.rs");
    assert_eq!(quote("a/", "sp ace é.txt"), "a/sp ace é.txt");
    assert_eq!(quote("b/", "t\tq\"b\\"), "\"b/t\\tq\\\"b\\\\\"");
    assert_eq!(quote("a/", "bell\x07\x1b"), "\"a/bell\\a\\033\"");
}
