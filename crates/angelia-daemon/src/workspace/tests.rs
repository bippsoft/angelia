//! Workspaces in temporary repositories made with the `jj` and `git` on
//! `PATH`. Each test runs both tools with its temporary directory as the
//! home directory, so the user configuration it writes there applies.

use std::process::Command;

use angelia_protocol::repository::Repository;

use super::*;
use crate::repository::tests::TempDir;

/// The user configuration of a test, which names an identity.
const GIT_USER: &str = "[user]\n\tname = Test\n\temail = test@example.com\n";
const JJ_USER: &str = "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n";

/// User configuration that signs every commit through a program that always
/// fails, so a commit succeeds only where the workspace turns signing off.
const GIT_SIGNING: &str = "[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = false\n";
const JJ_SIGNING: &str =
    "[signing]\nbehavior = \"own\"\nbackend = \"gpg\"\nbackends.gpg.program = \"false\"\n";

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
        let output = self.command(dir, program, args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn command(&self, dir: &Path, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.temp.0)
            .env("XDG_CONFIG_HOME", self.temp.0.join(".config"))
            .env_remove("JJ_CONFIG");
        command
    }

    /// A registered repository named `name` with one commit.
    fn repository(&self, name: &str, vcs: Vcs) -> Repository {
        let dir = self.temp.dir(name);
        std::fs::write(dir.join("README"), "one\n").unwrap();
        match vcs {
            Vcs::Jj => {
                self.run(&dir, "jj", &["git", "init", "--colocate"]);
                self.run(&dir, "jj", &["commit", "-m", "one"]);
            }
            Vcs::Git => {
                self.run(&dir, "git", &["init", "-q"]);
                self.run(&dir, "git", &["add", "README"]);
                self.run(&dir, "git", &["commit", "-q", "-m", "one"]);
            }
        }
        block_on(self.registry.register(dir.to_str().unwrap(), None)).unwrap()
    }

    /// From now on the user configuration signs every commit.
    fn sign_everything(&self) {
        let append = |path: PathBuf, text: &str| {
            let mut contents = std::fs::read_to_string(&path).unwrap();
            contents.push_str(text);
            std::fs::write(path, contents).unwrap();
        };
        append(self.temp.0.join(".gitconfig"), GIT_SIGNING);
        append(self.temp.0.join(".config/jj/config.toml"), JJ_SIGNING);
    }

    fn create(&self, task: &str, repository: &Repository) -> Result<Workspace, WorkspaceError> {
        block_on(
            self.workspaces
                .create(&self.registry, &task.into(), &repository.id),
        )
    }

    fn remove(&self, task: &str, force: bool) -> Result<bool, WorkspaceError> {
        block_on(self.workspaces.remove(&self.registry, &task.into(), force))
    }
}

fn refused(result: Result<impl std::fmt::Debug, WorkspaceError>, text: &str) {
    let error = result.unwrap_err();
    assert_eq!(
        error.to_error_object().code,
        error_code::WORKSPACE_REFUSED,
        "{error:?}"
    );
    assert!(error.to_string().contains(text), "{error}");
}

#[test]
fn a_jj_workspace_is_a_git_worktree_that_commits_unsigned() {
    let fixture = Fixture::new();
    let app = fixture.repository("app", Vcs::Jj);
    let root = Path::new(&app.path);
    let head = fixture.run(root, "git", &["rev-parse", "HEAD"]);
    fixture.sign_everything();

    let workspace = fixture.create("ta-1", &app).unwrap();
    let path = PathBuf::from(&workspace.path);
    assert_eq!(path, fixture.temp.0.join("state").join(DIR).join("ta-1"));
    assert_eq!(workspace.base, head);
    // A repeated request returns the same workspace.
    assert_eq!(fixture.create("ta-1", &app).unwrap(), workspace);

    // `git` works inside the workspace and starts from the base.
    assert_eq!(fixture.run(&path, "git", &["status", "--porcelain"]), "");
    assert_eq!(fixture.run(&path, "git", &["rev-parse", "HEAD"]), head);
    let listed = fixture.run(root, "jj", &["workspace", "list", "-T", r#"name ++ "\n""#]);
    assert!(listed.lines().any(|name| name == "ta-1"), "{listed}");

    // Only the workspace turns signing off, so its commits succeed.
    let behavior = ["config", "get", "signing.behavior"];
    assert_eq!(fixture.run(root, "jj", &behavior), "own");
    assert_eq!(fixture.run(&path, "jj", &behavior), "drop");
    std::fs::write(path.join("change"), "two\n").unwrap();
    fixture.run(&path, "jj", &["commit", "-m", "two"]);
    let gpgsign = ["config", "--get", "commit.gpgsign"];
    assert_eq!(fixture.run(&path, "git", &gpgsign), "false");
    assert_eq!(fixture.run(root, "git", &gpgsign), "true");
    std::fs::write(path.join("change"), "three\n").unwrap();
    fixture.run(&path, "git", &["commit", "-q", "-am", "three"]);

    // The records outlive a restart of the daemon.
    let reloaded = Workspaces::load(&fixture.temp.0.join("state")).unwrap();
    assert_eq!(reloaded.workspaces.into_inner(), vec![workspace]);
}

#[test]
fn a_jj_workspace_with_changes_is_kept_unless_forced() {
    let fixture = Fixture::new();
    let app = fixture.repository("app", Vcs::Jj);
    let root = Path::new(&app.path);

    let clean = fixture.create("ta-1", &app).unwrap();
    assert!(fixture.remove("ta-1", false).unwrap());
    assert!(!Path::new(&clean.path).exists());
    let listed = fixture.run(root, "jj", &["workspace", "list", "-T", r#"name ++ "\n""#]);
    assert_eq!(listed, "default");
    // The task has no workspace now, which a repeated removal reports.
    assert!(!fixture.remove("ta-1", false).unwrap());

    let workspace = fixture.create("ta-2", &app).unwrap();
    std::fs::write(Path::new(&workspace.path).join("draft"), "draft\n").unwrap();
    refused(
        fixture.remove("ta-2", false),
        "holds changes since its base",
    );
    assert!(Path::new(&workspace.path).exists());
    assert!(fixture.remove("ta-2", true).unwrap());
    assert!(!Path::new(&workspace.path).exists());
    // The snapshot of the agent's files stays in the repository.
    let kept = fixture.run(
        root,
        "jj",
        &["log", "--no-graph", "-r", "files(draft)", "-T", "commit_id"],
    );
    assert!(!kept.is_empty());
}

#[test]
fn a_git_worktree_commits_unsigned_and_is_kept_with_changes_unless_forced() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let root = Path::new(&lib.path);
    let head = fixture.run(root, "git", &["rev-parse", "HEAD"]);
    fixture.sign_everything();

    let workspace = fixture.create("ta-1", &lib).unwrap();
    let path = PathBuf::from(&workspace.path);
    assert_eq!(workspace.base, head);
    assert_eq!(fixture.run(&path, "git", &["status", "--porcelain"]), "");
    let gpgsign = ["config", "--get", "commit.gpgsign"];
    assert_eq!(fixture.run(&path, "git", &gpgsign), "false");
    assert_eq!(fixture.run(root, "git", &gpgsign), "true");

    // An untracked file is a change.
    std::fs::write(path.join("draft"), "draft\n").unwrap();
    refused(
        fixture.remove("ta-1", false),
        "holds changes since its base",
    );
    // So is a commit after the base, which succeeds unsigned.
    fixture.run(&path, "git", &["add", "draft"]);
    fixture.run(&path, "git", &["commit", "-q", "-m", "two"]);
    assert_eq!(fixture.run(&path, "git", &["status", "--porcelain"]), "");
    refused(
        fixture.remove("ta-1", false),
        "holds changes since its base",
    );

    assert!(fixture.remove("ta-1", true).unwrap());
    assert!(!path.exists());
    let listed = fixture.run(root, "git", &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
}

#[test]
fn requests_that_name_no_usable_task_or_repository_are_refused() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let app = fixture.repository("app", Vcs::Jj);

    for task in ["", "-a", "../a", "a/b", &"a".repeat(65)] {
        let error = fixture.create(task, &lib).unwrap_err();
        assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
        let error = fixture.remove(task, true).unwrap_err();
        assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
    }
    let unknown = Repository {
        id: "re-unknown".into(),
        ..lib.clone()
    };
    let error = fixture.create("ta-1", &unknown).unwrap_err();
    assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);

    fixture.create("ta-1", &lib).unwrap();
    refused(fixture.create("ta-1", &app), "already has a workspace");

    // A directory left at the path is not taken over.
    std::fs::create_dir_all(fixture.temp.0.join("state").join(DIR).join("ta-2")).unwrap();
    refused(fixture.create("ta-2", &lib), "already exists");

    for (name, args) in [("empty-git", ["init", "-q"]), ("empty-jj", ["git", "init"])] {
        let program = if name == "empty-git" { "git" } else { "jj" };
        let dir = fixture.temp.dir(name);
        fixture.run(&dir, program, &args);
        let empty = block_on(fixture.registry.register(dir.to_str().unwrap(), None)).unwrap();
        refused(fixture.create("ta-3", &empty), "has no commit");
    }
}

#[test]
fn two_requests_for_one_task_make_one_workspace() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let task = TaskId::from("ta-1");
    let create = || fixture.workspaces.create(&fixture.registry, &task, &lib.id);
    let (first, second) = block_on(async { tokio::join!(create(), create()) });
    assert_eq!(first.unwrap(), second.unwrap());
}

#[test]
fn a_forced_git_removal_keeps_head_and_files_in_a_ref() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let root = Path::new(&lib.path);
    fixture.sign_everything();
    let reference = format!("{}ta-1", removed::PREFIX);
    let index = || std::fs::read(root.join(".git/index")).unwrap();
    let branches = [
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/heads",
    ];
    let (root_index, root_branches) = (index(), fixture.run(root, "git", &branches));

    // The agent commits once and leaves a change, a new file and an ignored
    // file behind.
    let workspace = fixture.create("ta-1", &lib).unwrap();
    let path = PathBuf::from(&workspace.path);
    std::fs::write(path.join(".gitignore"), "secret\n").unwrap();
    fixture.run(&path, "git", &["add", ".gitignore"]);
    fixture.run(&path, "git", &["commit", "-q", "-m", "two"]);
    let head = fixture.run(&path, "git", &["rev-parse", "HEAD"]);
    std::fs::write(path.join("README"), "changed\n").unwrap();
    std::fs::write(path.join("draft"), "draft\n").unwrap();
    std::fs::write(path.join("secret"), "secret\n").unwrap();
    assert!(fixture.remove("ta-1", true).unwrap());
    assert!(!path.exists());

    // One unsigned commit on top of the agent's `HEAD` holds the files.
    let kept = fixture.run(root, "git", &["cat-file", "-p", &reference]);
    assert!(!kept.contains("gpgsig"), "{kept}");
    assert!(
        kept.contains(&format!("started from {}", workspace.base)),
        "{kept}"
    );
    let parents = fixture.run(root, "git", &["rev-list", "--parents", "-n1", &reference]);
    assert_eq!(
        parents.split(' ').skip(1).collect::<Vec<_>>(),
        [head.as_str()]
    );
    let show = |name: &str| format!("{reference}:{name}");
    assert_eq!(
        fixture.run(root, "git", &["show", &show("README")]),
        "changed"
    );
    assert_eq!(fixture.run(root, "git", &["show", &show("draft")]), "draft");
    let mut ignored = fixture.command(root, "git", &["cat-file", "-e", &show("secret")]);
    assert!(!ignored.output().unwrap().status.success());

    // The repository root is as it was.
    assert_eq!(fixture.run(root, "git", &["status", "--porcelain"]), "");
    assert_eq!(index(), root_index);
    assert_eq!(fixture.run(root, "git", &branches), root_branches);

    // The files come back uncommitted on top of the agent's `HEAD`.
    let restored = fixture.temp.0.join("restored");
    let restored_path = restored.to_str().unwrap();
    fixture.run(
        root,
        "git",
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            restored_path,
            &reference,
        ],
    );
    fixture.run(&restored, "git", &["reset", "-q", "HEAD^"]);
    assert_eq!(fixture.run(&restored, "git", &["rev-parse", "HEAD"]), head);
    let status = fixture.run(&restored, "git", &["status", "--porcelain"]);
    assert_eq!(status, "M README\n?? draft");
    fixture.run(
        root,
        "git",
        &["worktree", "remove", "--force", restored_path],
    );

    // A second removal for the task keeps the first one as a parent.
    let first = fixture.run(root, "git", &["rev-parse", &reference]);
    let again = fixture.create("ta-1", &lib).unwrap();
    std::fs::write(Path::new(&again.path).join("draft"), "again\n").unwrap();
    assert!(fixture.remove("ta-1", true).unwrap());
    let parents = fixture.run(root, "git", &["rev-list", "--parents", "-n1", &reference]);
    let parents: Vec<_> = parents.split(' ').skip(1).collect();
    assert_eq!(parents, [workspace.base.as_str(), first.as_str()]);
    assert_eq!(fixture.run(root, "git", &["show", &show("draft")]), "again");
}

#[test]
fn a_git_removal_without_changes_writes_no_ref() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let root = Path::new(&lib.path);
    for (task, force) in [("ta-1", false), ("ta-2", true)] {
        fixture.create(task, &lib).unwrap();
        assert!(fixture.remove(task, force).unwrap());
    }
    let refs = ["for-each-ref", removed::PREFIX];
    assert_eq!(fixture.run(root, "git", &refs), "");
}

#[test]
fn a_git_workspace_whose_files_cannot_be_kept_stays() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git);
    let root = Path::new(&lib.path);
    // A ref below the name stops git from writing the ref itself.
    let below = format!("{}ta-1/other", removed::PREFIX);
    fixture.run(root, "git", &["update-ref", &below, "HEAD"]);

    let workspace = fixture.create("ta-1", &lib).unwrap();
    std::fs::write(Path::new(&workspace.path).join("draft"), "draft\n").unwrap();
    refused(fixture.remove("ta-1", true), "could not be kept");
    assert!(Path::new(&workspace.path).join("draft").exists());
    let reloaded = Workspaces::load(&fixture.temp.0.join("state")).unwrap();
    assert_eq!(reloaded.workspaces.into_inner(), vec![workspace]);
}
