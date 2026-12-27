//! Landing commits in temporary repositories made with the `jj` and `git`
//! on `PATH`, with the temporary directory as the home directory.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

use angelia_protocol::error_code;
use angelia_protocol::repository::{Repository, Vcs};
use angelia_protocol::workspace::{Whitespace, WorkspaceDiffParams};

use super::*;
use crate::repository::tests::TempDir;

const GIT_USER: &str = "[user]\n\tname = Test\n\temail = test@example.com\n";
const JJ_USER: &str = "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n";

/// An armored signature as `gpg` prints it, with the blank line after the
/// armor header that git keeps as a line holding one space.
const SIGNATURE: &str =
    "-----BEGIN PGP SIGNATURE-----\n\niQEzBAABCAAdFiEE\n=abcd\n-----END PGP SIGNATURE-----\n";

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

    /// Runs `program` with `args` in `dir` and returns its standard output.
    fn run(&self, dir: &Path, program: &str, args: &[&str]) -> String {
        let output = self.command(dir, program, args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// Writes `bytes` into the object store as a commit and returns its id.
    fn hash_commit(&self, dir: &Path, bytes: &[u8]) -> String {
        let args = ["hash-object", "-t", "commit", "-w", "--stdin"];
        let mut child = self
            .command(dir, "git", &args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A registered repository named `name` whose first commit holds
    /// `files`. `sha256` makes a git repository with SHA-256 object ids.
    fn repository(&self, name: &str, vcs: Vcs, sha256: bool, files: &[(&str, &str)]) -> Repository {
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
                let format = if sha256 { "sha256" } else { "sha1" };
                let format = format!("--object-format={format}");
                self.run(&dir, "git", &["init", "-q", &format]);
                self.run(&dir, "git", &["add", "--all"]);
                self.run(&dir, "git", &["commit", "-q", "-m", "one"]);
            }
        }
        block_on(self.registry.register(dir.to_str().unwrap(), None)).unwrap()
    }

    /// The workspace of `task` in `repository`.
    fn create(&self, task: &str, repository: &Repository) -> Workspace {
        block_on(
            self.workspaces
                .create(&self.registry, &task.into(), &repository.id),
        )
        .unwrap()
    }

    /// The tree a review of `task` approves.
    fn approve(&self, task: &str) -> String {
        let params = WorkspaceDiffParams {
            task: task.into(),
            tree: None,
            offset: 0,
            limit: None,
            whitespace: Whitespace::Show,
        };
        block_on(self.workspaces.diff(&self.registry, &params))
            .unwrap()
            .tree
    }

    fn land(&self, params: &LandingParams) -> Result<LandingCommit, WorkspaceError> {
        block_on(self.workspaces.landing(&self.registry, params))
    }

    /// The payload and the signature `git verify-commit` hands to the
    /// signature program for `commit`, read through a program that records
    /// them.
    fn verified(&self, dir: &Path, commit: &str) -> (Vec<u8>, String) {
        let out = self.temp.dir("verify");
        let program = self.temp.0.join("record-gpg");
        let script = format!(
            "#!/bin/sh\n\
             while [ $# -gt 0 ]; do\n\
             \x20 if [ \"$1\" = --verify ]; then cp \"$2\" '{out}/signature'; fi\n\
             \x20 shift\n\
             done\n\
             cat > '{out}/payload'\n",
            out = out.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let option = format!("gpg.program={}", program.display());
        // The recording program reports no valid signature, so git fails.
        let _ = self
            .command(dir, "git", &["-c", &option, "verify-commit", commit])
            .output()
            .unwrap();
        (
            std::fs::read(out.join("payload")).unwrap(),
            std::fs::read_to_string(out.join("signature")).unwrap(),
        )
    }
}

fn write(dir: &Path, path: &str, contents: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn person(name: &str, seconds: i64) -> Person {
    Person {
        name: name.to_owned(),
        email: format!("{}@example.com", name.to_lowercase()),
        seconds,
        offset: 3600,
    }
}

fn params(task: &str, tree: &str, parent: &str) -> LandingParams {
    LandingParams {
        task: task.into(),
        tree: tree.to_owned(),
        parent: parent.to_owned(),
        author: person("Agent", 1_798_000_000),
        committer: person("Reviewer", 1_798_000_060),
        message: "Land the task.\n\nThe agent's work, as reviewed.\n".to_owned(),
    }
}

/// The paths whose entries differ between `from` and `to`.
fn paths(fixture: &Fixture, dir: &Path, from: &str, to: &str) -> Vec<String> {
    let args = ["diff-tree", "-r", "--no-renames", "--name-only", from, to];
    let output = fixture.run(dir, "git", &args);
    output.lines().map(str::to_owned).collect()
}

#[test]
fn a_git_landing_commits_the_approved_tree_as_git_would() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, false, &[("README", "one\n")]);
    let workspace = fixture.create("ta-1", &lib);
    let path = Path::new(&workspace.path);
    write(path, "README", "two\n");
    write(path, "src/new.rs", "fn main() {}\n");
    let tree = fixture.approve("ta-1");
    // A change after the review stays out of the landing.
    write(path, "late.txt", "unseen\n");

    let landing = fixture
        .land(&params("ta-1", &tree, &workspace.base))
        .unwrap();
    assert_eq!(landing.header, SignatureHeader::Gpgsig);
    assert_eq!(landing.tree(), tree);
    assert_eq!(landing.parent(), workspace.base);

    // The payload is the commit `git commit-tree` writes from the same
    // inputs, byte for byte.
    let mut command = fixture.command(
        path,
        "git",
        &[
            "commit-tree",
            "--no-gpg-sign",
            &tree,
            "-p",
            &workspace.base,
            "-m",
            "Land the task.",
            "-m",
            "The agent's work, as reviewed.",
        ],
    );
    command
        .env("GIT_AUTHOR_NAME", "Agent")
        .env("GIT_AUTHOR_EMAIL", "agent@example.com")
        .env("GIT_AUTHOR_DATE", "@1798000000 +0100")
        .env("GIT_COMMITTER_NAME", "Reviewer")
        .env("GIT_COMMITTER_EMAIL", "reviewer@example.com")
        .env("GIT_COMMITTER_DATE", "@1798000060 +0100");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let by_git = String::from_utf8(output.stdout).unwrap();
    let raw = fixture.run(path, "git", &["cat-file", "commit", by_git.trim()]);
    assert_eq!(format!("{raw}\n").as_bytes(), landing.payload);

    // Git reads the signature from `gpgsig` and signs over the payload.
    let signed = landing.signed(SIGNATURE).unwrap();
    let text = String::from_utf8(signed.clone()).unwrap();
    assert!(
        text.contains("\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEz"),
        "{text}"
    );
    let commit = fixture.hash_commit(path, &signed);
    let (payload, signature) = fixture.verified(path, &commit);
    assert_eq!(payload, landing.payload);
    assert_eq!(signature, SIGNATURE);
    let raw = fixture.run(path, "git", &["cat-file", "commit", &commit]);
    assert!(!raw.contains("gpgsig-sha256"));
}

#[test]
fn a_sha256_repository_carries_the_signature_in_gpgsig_sha256() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, true, &[("README", "one\n")]);
    let workspace = fixture.create("ta-1", &lib);
    let path = Path::new(&workspace.path);
    assert_eq!(workspace.base.len(), 64);
    write(path, "README", "two\n");
    let tree = fixture.approve("ta-1");

    let landing = fixture
        .land(&params("ta-1", &tree, &workspace.base))
        .unwrap();
    assert_eq!(landing.header, SignatureHeader::GpgsigSha256);
    let signed = landing.signed(SIGNATURE).unwrap();
    let text = String::from_utf8(signed.clone()).unwrap();
    assert!(text.contains("\ngpgsig-sha256 -----BEGIN"), "{text}");
    assert!(!text.contains("\ngpgsig "), "{text}");

    let commit = fixture.hash_commit(path, &signed);
    assert_eq!(commit.len(), 64);
    let (payload, signature) = fixture.verified(path, &commit);
    assert_eq!(payload, landing.payload);
    assert_eq!(signature, SIGNATURE);
}

#[test]
fn the_same_inputs_give_the_same_commit() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, false, &[("README", "one\n")]);
    let workspace = fixture.create("ta-1", &lib);
    write(Path::new(&workspace.path), "README", "two\n");
    let tree = fixture.approve("ta-1");
    let request = params("ta-1", &tree, &workspace.base);

    let first = fixture.land(&request).unwrap();
    let second = fixture.land(&request).unwrap();
    assert_eq!(first.payload, second.payload);
    assert_eq!(
        first.signed(SIGNATURE).unwrap(),
        second.signed(SIGNATURE).unwrap()
    );

    // Each input is part of the bytes.
    let mut later = request.clone();
    later.committer.seconds += 1;
    assert_ne!(fixture.land(&later).unwrap().payload, first.payload);
    let mut elsewhere = request.clone();
    elsewhere.author.offset = -18_000;
    let payload = String::from_utf8(fixture.land(&elsewhere).unwrap().payload).unwrap();
    assert!(
        payload.contains("agent@example.com> 1798000000 -0500\n"),
        "{payload}"
    );
}

#[test]
fn a_jj_landing_onto_a_moved_target_keeps_both_sides() {
    let fixture = Fixture::new();
    let files = [
        ("README", "one\n"),
        ("lib.rs", "old\n"),
        ("gone.txt", "gone\n"),
    ];
    let lib = fixture.repository("lib", Vcs::Jj, false, &files);
    let workspace = fixture.create("ta-1", &lib);
    let path = Path::new(&workspace.path);
    write(path, "lib.rs", "new\n");
    std::fs::remove_file(path.join("gone.txt")).unwrap();
    write(path, "src/added.rs", "added\n");
    let tree = fixture.approve("ta-1");

    // The target moves at the repository root with a change of its own.
    let root = Path::new(&lib.path);
    write(root, "README", "two\n");
    write(root, "docs/guide.md", "guide\n");
    fixture.run(root, "jj", &["commit", "-m", "two"]);
    let args = [
        "--ignore-working-copy",
        "log",
        "--no-graph",
        "-r",
        "@-",
        "-T",
        "commit_id",
    ];
    let tip = fixture.run(root, "jj", &args);
    assert_ne!(tip, workspace.base);

    let landing = fixture.land(&params("ta-1", &tree, &tip)).unwrap();
    assert_eq!(landing.parent(), tip);
    // The commit introduces the reviewed changes on the tip and nothing
    // else.
    let landed = landing.tree();
    assert_eq!(
        paths(&fixture, path, &tip, &landed),
        paths(&fixture, path, &workspace.base, &tree)
    );
    let show = |object: &str| fixture.run(path, "git", &["show", object]);
    assert_eq!(show(&format!("{landed}:README")), "two");
    assert_eq!(show(&format!("{landed}:docs/guide.md")), "guide");
    assert_eq!(show(&format!("{landed}:lib.rs")), "new");
    assert_eq!(show(&format!("{landed}:src/added.rs")), "added");
    let listed = fixture.run(path, "git", &["ls-tree", "-r", "--name-only", &landed]);
    assert!(!listed.contains("gone.txt"), "{listed}");
}

#[test]
fn a_path_both_sides_changed_refuses_the_landing() {
    let fixture = Fixture::new();
    let files = [("README", "one\n"), ("lib.rs", "old\n")];
    let lib = fixture.repository("lib", Vcs::Git, false, &files);
    let workspace = fixture.create("ta-1", &lib);
    write(Path::new(&workspace.path), "lib.rs", "agent\n");
    let tree = fixture.approve("ta-1");

    let root = Path::new(&lib.path);
    write(root, "lib.rs", "target\n");
    fixture.run(root, "git", &["commit", "-q", "-am", "two"]);
    let tip = fixture.run(root, "git", &["rev-parse", "HEAD"]);

    let error = fixture.land(&params("ta-1", &tree, &tip)).unwrap_err();
    assert_eq!(error.to_error_object().code, error_code::WORKSPACE_REFUSED);
    let message = error.to_string();
    assert!(message.contains("the target changed lib.rs"), "{message}");

    // The same change on both sides lands, since the approved file is what
    // the tip already holds.
    write(root, "lib.rs", "agent\n");
    write(root, "other.txt", "other\n");
    fixture.run(root, "git", &["add", "--all"]);
    fixture.run(root, "git", &["commit", "-q", "-m", "three"]);
    let tip = fixture.run(root, "git", &["rev-parse", "HEAD"]);
    let landing = fixture.land(&params("ta-1", &tree, &tip)).unwrap();
    let tip_tree = fixture.run(root, "git", &["rev-parse", &format!("{tip}^{{tree}}")]);
    assert_eq!(landing.tree(), tip_tree);
}

#[test]
fn a_file_where_the_task_made_a_directory_refuses_the_landing() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, false, &[("README", "one\n")]);
    let workspace = fixture.create("ta-1", &lib);
    write(Path::new(&workspace.path), "notes/today.md", "agent\n");
    let tree = fixture.approve("ta-1");

    let root = Path::new(&lib.path);
    write(root, "notes", "a file\n");
    fixture.run(root, "git", &["add", "--all"]);
    fixture.run(root, "git", &["commit", "-q", "-m", "two"]);
    let tip = fixture.run(root, "git", &["rev-parse", "HEAD"]);

    let error = fixture.land(&params("ta-1", &tree, &tip)).unwrap_err();
    assert_eq!(error.to_error_object().code, error_code::WORKSPACE_REFUSED);
    assert!(error.to_string().contains("reviewed again"), "{error}");
}

#[test]
fn a_landing_checks_its_inputs() {
    let fixture = Fixture::new();
    let lib = fixture.repository("lib", Vcs::Git, false, &[("README", "one\n")]);
    let workspace = fixture.create("ta-1", &lib);
    write(Path::new(&workspace.path), "README", "two\n");
    let tree = fixture.approve("ta-1");
    let code = |params: LandingParams| fixture.land(&params).unwrap_err().to_error_object().code;

    // A commit is no tree, a tree is no commit, and a short id is neither.
    let base = workspace.base.as_str();
    assert_eq!(code(params("ta-1", base, base)), error_code::INVALID_PARAMS);
    assert_eq!(
        code(params("ta-1", &tree, &tree)),
        error_code::INVALID_PARAMS
    );
    assert_eq!(
        code(params("ta-1", &tree, &base[..12])),
        error_code::INVALID_PARAMS
    );
    assert_eq!(
        code(params("ta-2", &tree, base)),
        error_code::WORKSPACE_REFUSED
    );

    // A name that would end the identity early cannot be written.
    let mut request = params("ta-1", &tree, base);
    request.author.name = "Agent <evil>".to_owned();
    assert_eq!(code(request), error_code::WORKSPACE_REFUSED);

    let landing = fixture.land(&params("ta-1", &tree, base)).unwrap();
    assert!(landing.signed("\n").is_err());
    assert!(landing.signed("sig\r\nnature").is_err());
}
