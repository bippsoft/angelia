//! Landings from temporary clones of a local bare remote, made with the
//! `jj`, `git` and `gpg` on `PATH`, with the temporary directory as the home
//! directory. Each signature comes from a key made for the test.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use angelia_protocol::repository::Repository;
use angelia_protocol::workspace::{Whitespace, WorkspaceDiffParams};
use async_trait::async_trait;

use super::*;
use crate::forge::{BranchRules, CheckResult, PullRequest, RequiredCheck};
use crate::repository::Registry;
use crate::repository::tests::TempDir;
use crate::workspace::Workspaces;
use crate::workspace::landing::{LandingCommit, LandingParams, Person};

const GIT_USER: &str = "[user]\n\tname = Test\n\temail = test@example.com\n";
const JJ_USER: &str = "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n";

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// An OpenPGP key made for one test in a GnuPG home of its own, whose agent
/// stops when the key is dropped.
pub(crate) struct Signer {
    pub home: PathBuf,
    /// The armored public key.
    pub public: PathBuf,
    pub fingerprint: String,
}

impl Signer {
    /// A new Ed25519 signing key for `email`. The home sits under `/tmp`
    /// when the temporary directory has a long path, since the agent's
    /// socket path has to fit in about 100 bytes.
    pub fn new(email: &str) -> Self {
        use std::os::unix::fs::DirBuilderExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let temp = std::env::temp_dir();
        let base = if temp.as_os_str().len() > 40 && Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            temp
        };
        let name = format!(
            "agpg-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let home = base.join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .unwrap();
        let mut signer = Self {
            public: home.join("public.asc"),
            home,
            fingerprint: String::new(),
        };
        let user = format!("Signer <{email}>");
        signer.gpg(&["--quick-gen-key", &user, "ed25519", "sign", "never"]);
        let public = signer.public.to_str().unwrap().to_owned();
        signer.gpg(&["--armor", "--output", &public, "--export"]);
        let listed = signer.gpg(&["--with-colons", "--list-keys"]);
        signer.fingerprint = listed
            .lines()
            .find_map(|line| line.strip_prefix("fpr:"))
            .and_then(|fields| fields.split(':').nth(8))
            .unwrap()
            .to_owned();
        signer
    }

    fn gpg(&self, args: &[&str]) -> String {
        let output = Command::new("gpg")
            .arg("--homedir")
            .arg(&self.home)
            .args(["--batch", "--pinentry-mode", "loopback", "--passphrase", ""])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "gpg {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Adds the user ID `user` to the key, revokes it when `revoked`, and
    /// exports the public key again.
    fn add_user(&self, user: &str, revoked: bool) {
        let fingerprint = self.fingerprint.as_str();
        self.gpg(&["--quick-add-uid", fingerprint, user]);
        if revoked {
            self.gpg(&["--quick-revoke-uid", fingerprint, user]);
        }
        let public = self.public.to_str().unwrap();
        self.gpg(&["--armor", "--yes", "--output", public, "--export"]);
    }

    /// An armored detached signature over `payload`.
    pub fn sign(&self, payload: &[u8]) -> String {
        let file = self.home.join("payload");
        std::fs::write(&file, payload).unwrap();
        let file = file.to_str().unwrap().to_owned();
        self.gpg(&["--armor", "--detach-sign", "--output", "-", &file])
    }
}

impl Drop for Signer {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(&self.home)
            .args(["--kill", "all"])
            .output();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

struct Fixture {
    temp: TempDir,
    registry: Registry,
    workspaces: Workspaces,
    signer: Signer,
    /// The bare repository every clone names as `origin`.
    remote: PathBuf,
    /// A clone that moves the target behind the landing's back.
    other: PathBuf,
}

impl Fixture {
    /// A bare remote whose `main` holds one commit, and a second clone of it.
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
        let fixture = Self {
            registry: Registry::load(&state, tools).unwrap(),
            workspaces: Workspaces::load(&state).unwrap(),
            signer: Signer::new("reviewer@example.com"),
            remote: temp.0.join("remote.git"),
            other: temp.0.join("other"),
            temp,
        };
        let remote = fixture.remote.to_str().unwrap();
        let other = fixture.other.to_str().unwrap();
        fixture.run(
            &fixture.temp.0,
            "git",
            &["init", "-q", "--bare", "-b", "main", remote],
        );
        fixture.run(&fixture.temp.0, "git", &["clone", "-q", remote, other]);
        std::fs::write(fixture.other.join("a.txt"), "one\n").unwrap();
        fixture.commit_and_push("one");
        fixture
    }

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

    /// Commits everything in the other clone and pushes it to `main`.
    fn commit_and_push(&self, message: &str) -> String {
        self.run(&self.other, "git", &["add", "--all"]);
        self.run(&self.other, "git", &["commit", "-q", "-m", message]);
        self.run(&self.other, "git", &["push", "-q", "origin", "HEAD:main"]);
        self.run(&self.other, "git", &["rev-parse", "HEAD"])
    }

    /// Moves `main` on the remote to a new commit and returns it.
    fn move_target(&self) -> String {
        std::fs::write(self.other.join("b.txt"), "moved\n").unwrap();
        self.commit_and_push("moved")
    }

    /// The commit `reference` names on the remote, if any.
    fn remote_ref(&self, reference: &str) -> Option<String> {
        let output = Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", reference])
            .current_dir(&self.remote)
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
    }

    /// A clone of the remote named `name`, by its path.
    fn clone_of_remote(&self, name: &str) -> String {
        let remote = self.remote.to_str().unwrap();
        let path = self.temp.0.join(name).to_str().unwrap().to_owned();
        self.run(&self.temp.0, "git", &["clone", "-q", remote, &path]);
        path
    }

    /// A registered clone named `name`, with the workspace of `task` that
    /// changes `a.txt`, and the job that lands it signed.
    fn job(&self, name: &str, vcs: Vcs, task: &str) -> Job {
        let remote = self.remote.to_str().unwrap();
        let dir = self.temp.0.join(name);
        let path = dir.to_str().unwrap();
        match vcs {
            Vcs::Git => self.run(&self.temp.0, "git", &["clone", "-q", remote, path]),
            Vcs::Jj => self.run(
                &self.temp.0,
                "jj",
                &["git", "clone", "--colocate", remote, path],
            ),
        };
        let repository: Repository = block_on(self.registry.register(path, None)).unwrap();
        let workspace = block_on(self.workspaces.create(
            &self.registry,
            &task.into(),
            &repository.id,
        ))
        .unwrap();
        std::fs::write(Path::new(&workspace.path).join("a.txt"), "two\n").unwrap();
        let diff = WorkspaceDiffParams {
            task: task.into(),
            tree: None,
            offset: 0,
            limit: None,
            whitespace: Whitespace::Show,
        };
        let tree = block_on(self.workspaces.diff(&self.registry, &diff))
            .unwrap()
            .tree;
        let person = Person {
            name: "Reviewer".into(),
            email: "reviewer@example.com".into(),
            seconds: 1_798_000_000,
            offset: 0,
        };
        let params = LandingParams {
            task: task.into(),
            tree,
            parent: workspace.base.clone(),
            author: person.clone(),
            committer: person,
            message: "Land the task.\n".into(),
        };
        let landing: LandingCommit =
            block_on(self.workspaces.landing(&self.registry, &params)).unwrap();
        let signature = self.signer.sign(&landing.payload);
        let signer = block_on(verify(
            self.registry.tools(),
            &self.temp.0,
            Some(&self.signer.public),
            &landing.payload,
            &signature,
            "reviewer@example.com",
        ))
        .unwrap();
        assert_eq!(signer, self.signer.fingerprint);
        Job {
            tools: self.registry.tools().clone(),
            state: self.temp.0.join("state"),
            root: repository.path,
            vcs,
            binding: SigningBinding {
                nonce: "0".repeat(32),
                tenant: "default".into(),
                repository: repository.id,
                task: task.into(),
                target: "refs/heads/main".into(),
                parent: workspace.base,
            },
            commit: landing.signed(&signature).unwrap(),
            summary: landing.summary(),
            signer,
            timing: Timing {
                poll: Duration::from_millis(10),
                checks: Duration::from_secs(5),
                merged: Duration::from_millis(50),
            },
        }
    }
}

/// A forge whose checks run `during` and then report `state` for one
/// required check, and which records the pull requests it opened.
struct FakeForge {
    state: CheckState,
    during: Box<dyn Fn() + Send + Sync>,
    opened: Mutex<Vec<NewPullRequest>>,
}

impl FakeForge {
    fn new(state: CheckState, during: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            state,
            during: Box::new(during),
            opened: Mutex::default(),
        })
    }

    fn merged_request(&self) -> PullRequest {
        PullRequest {
            number: 1,
            url: "https://forge.example/o/r/pull/1".into(),
            head_sha: String::new(),
            state: PullRequestState::Merged,
        }
    }
}

#[async_trait]
impl Forge for FakeForge {
    async fn open_pull_request(
        &self,
        _: &forge::Repository,
        request: &NewPullRequest,
    ) -> Result<PullRequest, ForgeError> {
        self.opened.lock().unwrap().push(request.clone());
        Ok(self.merged_request())
    }

    async fn pull_request(&self, _: &forge::Repository, _: u64) -> Result<PullRequest, ForgeError> {
        Ok(self.merged_request())
    }

    async fn branch_rules(
        &self,
        _: &forge::Repository,
        _: &str,
    ) -> Result<BranchRules, ForgeError> {
        Ok(BranchRules {
            required_checks: vec![RequiredCheck {
                name: "ci".into(),
                app_id: None,
            }],
            ..BranchRules::default()
        })
    }

    async fn checks(
        &self,
        _: &forge::Repository,
        _: &str,
        required: &[RequiredCheck],
    ) -> Result<Vec<CheckResult>, ForgeError> {
        (self.during)();
        Ok(required
            .iter()
            .map(|check| CheckResult {
                check: check.clone(),
                state: self.state,
            })
            .collect())
    }
}

fn on_forge(forge: &Arc<FakeForge>) -> Option<ForgeTarget> {
    let repository = forge::Repository { path: "o/r".into() };
    Some((Arc::clone(forge) as Arc<dyn Forge>, repository))
}

#[test]
fn a_signed_commit_lands_on_the_bare_remote_by_fast_forward() {
    let fixture = Fixture::new();
    let job = fixture.job("lib", Vcs::Git, "ta-1");
    let parent = job.binding.parent.clone();
    let landed = block_on(run(&job, None)).unwrap();
    assert_eq!(landed.pull_request, None);
    assert_eq!(
        fixture.remote_ref("refs/heads/main"),
        Some(landed.commit.clone())
    );
    assert_eq!(
        fixture.remote_ref("refs/heads/angelia/ta-1"),
        Some(landed.commit.clone())
    );
    let parents = fixture.run(
        &fixture.remote,
        "git",
        &["rev-parse", &format!("{}^@", landed.commit)],
    );
    assert_eq!(parents, parent);
    // Git finds a good signature from the signer's key on the remote.
    let output = Command::new("git")
        .args(["verify-commit", "--raw", &landed.commit])
        .current_dir(&fixture.remote)
        .env("GNUPGHOME", &fixture.signer.home)
        .output()
        .unwrap();
    let status = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{status}");
    assert!(
        status.contains(&format!("VALIDSIG {}", fixture.signer.fingerprint)),
        "{status}"
    );
}

#[test]
fn the_target_defaults_to_the_branch_head_names_on_the_remote() {
    let fixture = Fixture::new();
    let root = fixture.clone_of_remote("lib");
    let tools = fixture.registry.tools();
    let tip = fixture.remote_ref("refs/heads/main").unwrap();
    let main = ("refs/heads/main".to_owned(), tip);
    assert_eq!(block_on(target_tip(tools, &root, None)), Ok(main.clone()));
    assert_eq!(
        block_on(target_tip(tools, &root, Some("refs/heads/main"))),
        Ok(main)
    );
    let missing = block_on(target_tip(tools, &root, Some("refs/heads/dev"))).unwrap_err();
    assert_eq!(missing, "`origin` has no branch refs/heads/dev");

    let remote = fixture.remote.to_str().unwrap();
    let head = ["-C", remote, "symbolic-ref", "HEAD", "refs/heads/gone"];
    fixture.run(&fixture.temp.0, "git", &head);
    let unnamed = block_on(target_tip(tools, &root, None)).unwrap_err();
    assert!(
        unnamed.contains("names no branch as its `HEAD`"),
        "{unnamed}"
    );
}

#[test]
fn a_target_that_moved_since_the_last_fetch_is_fetched() {
    let fixture = Fixture::new();
    let root = fixture.clone_of_remote("lib");
    let moved = fixture.move_target();
    let object = format!("{moved}^{{commit}}");
    let held = Command::new("git")
        .args(["cat-file", "-e", &object])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!held.status.success(), "the clone already holds {moved}");
    let read = block_on(target_tip(fixture.registry.tools(), &root, None));
    assert_eq!(read, Ok(("refs/heads/main".to_owned(), moved)));
    fixture.run(Path::new(&root), "git", &["cat-file", "-e", &object]);
}

#[test]
fn a_moved_target_aborts_the_landing_before_any_push() {
    let fixture = Fixture::new();
    let job = fixture.job("lib", Vcs::Git, "ta-1");
    let moved = fixture.move_target();
    let error = block_on(run(&job, None)).unwrap_err();
    assert!(
        matches!(&error, LandingError::Moved { found: Some(found), .. } if *found == moved),
        "{error}"
    );
    let stopped = error.stopped();
    assert_eq!(stopped.code, LandingStopCode::TargetMoved);
    assert!(stopped.message.contains(&moved), "{stopped:?}");
    assert_eq!(fixture.remote_ref("refs/heads/main"), Some(moved));
    assert_eq!(fixture.remote_ref("refs/heads/angelia/ta-1"), None);
}

#[test]
fn a_target_that_moves_while_the_checks_run_refuses_the_fast_forward() {
    let fixture = Fixture::new();
    let job = fixture.job("lib", Vcs::Git, "ta-1");
    let moved = Arc::new(Mutex::new(None));
    let forge = {
        let moved = Arc::clone(&moved);
        let remote = fixture.remote.clone();
        let other = fixture.other.clone();
        let home = fixture.temp.0.clone();
        FakeForge::new(CheckState::Passed, move || {
            let mut moved = moved.lock().unwrap();
            if moved.is_some() {
                return;
            }
            std::fs::write(other.join("b.txt"), "moved\n").unwrap();
            for args in [
                &["add", "--all"][..],
                &["commit", "-q", "-m", "moved"],
                &["push", "-q", "origin", "HEAD:main"],
            ] {
                let status = Command::new("git")
                    .args(args)
                    .current_dir(&other)
                    .env("HOME", &home)
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            let head = Command::new("git")
                .args(["rev-parse", "refs/heads/main"])
                .current_dir(&remote)
                .output()
                .unwrap();
            *moved = Some(String::from_utf8(head.stdout).unwrap().trim().to_owned());
        })
    };
    let error = block_on(run(&job, on_forge(&forge))).unwrap_err();
    assert!(matches!(error, LandingError::Moved { .. }), "{error}");
    let moved = moved.lock().unwrap().clone();
    assert_eq!(fixture.remote_ref("refs/heads/main"), moved);
    // The task branch and its pull request were made before the target moved.
    let opened = forge.opened.lock().unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].head.as_str(), "angelia/ta-1");
    assert_eq!(opened[0].base, "main");
    assert_eq!(opened[0].title, "Land the task.");
    assert!(fixture.remote_ref("refs/heads/angelia/ta-1").is_some());
}

#[test]
fn a_failed_check_stops_the_landing_and_a_passed_one_lands_it() {
    let fixture = Fixture::new();
    let job = fixture.job("lib", Vcs::Git, "ta-1");
    let parent = job.binding.parent.clone();
    let failing = FakeForge::new(CheckState::Failed, || {});
    let error = block_on(run(&job, on_forge(&failing))).unwrap_err();
    assert!(
        matches!(&error, LandingError::ChecksFailed(names) if names == &["ci"]),
        "{error}"
    );
    let stopped = error.stopped();
    assert_eq!(stopped.code, LandingStopCode::ChecksFailed);
    assert!(stopped.message.contains("ci"), "{stopped:?}");
    assert_eq!(fixture.remote_ref("refs/heads/main"), Some(parent));

    let passing = FakeForge::new(CheckState::Passed, || {});
    let landed = block_on(run(&job, on_forge(&passing))).unwrap();
    assert_eq!(
        landed.pull_request.as_deref(),
        Some("https://forge.example/o/r/pull/1")
    );
    assert_eq!(fixture.remote_ref("refs/heads/main"), Some(landed.commit));
}

#[test]
fn checks_that_never_pass_stop_the_landing_in_time() {
    let fixture = Fixture::new();
    let mut job = fixture.job("lib", Vcs::Git, "ta-1");
    job.timing.checks = Duration::from_millis(30);
    let pending = FakeForge::new(CheckState::Pending, || {});
    let error = block_on(run(&job, on_forge(&pending))).unwrap_err();
    assert!(matches!(error, LandingError::ChecksTimedOut(_)), "{error}");
    assert_eq!(error.stopped().code, LandingStopCode::ChecksTimedOut);
    assert_eq!(
        fixture.remote_ref("refs/heads/main"),
        Some(job.binding.parent.clone())
    );
}

#[test]
fn a_push_the_remote_refuses_stops_the_landing_with_its_output() {
    let fixture = Fixture::new();
    let job = fixture.job("lib", Vcs::Git, "ta-1");
    let hook = fixture.remote.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        "#!/bin/sh\necho \"protected by policy\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let error = block_on(run(&job, None)).unwrap_err();
    let stopped = error.stopped();
    assert_eq!(stopped.code, LandingStopCode::PushRefused, "{error}");
    assert!(
        stopped.message.contains("refs/heads/angelia/ta-1"),
        "{stopped:?}"
    );
    assert!(
        stopped.message.contains("protected by policy"),
        "{stopped:?}"
    );
    assert_eq!(fixture.remote_ref("refs/heads/angelia/ta-1"), None);
}

#[test]
fn a_stop_message_is_cut_on_a_character_and_never_empty() {
    // Each euro sign takes three bytes, so the cut falls inside one.
    let long = "\u{20ac}".repeat(STOP_MESSAGE);
    let stopped = stop(LandingStopCode::Failed, &long);
    assert_eq!(stopped.message.len(), STOP_MESSAGE - STOP_MESSAGE % 3);
    assert!(stopped.message.chars().all(|c| c == '\u{20ac}'));
    assert_eq!(
        stop(LandingStopCode::SigningDeclined, "  ").message,
        "the landing stopped"
    );
}

#[test]
fn a_jj_landing_imports_the_landed_commit() {
    let fixture = Fixture::new();
    let job = fixture.job("app", Vcs::Jj, "ta-2");
    let landed = block_on(run(&job, None)).unwrap();
    assert!(landed.imported);
    assert_eq!(
        fixture.remote_ref("refs/heads/main"),
        Some(landed.commit.clone())
    );
    let args = [
        "--ignore-working-copy",
        "log",
        "--no-graph",
        "-r",
        "main@origin",
        "-T",
        "commit_id",
    ];
    let root = Path::new(&job.root);
    assert_eq!(fixture.run(root, "jj", &args), landed.commit);
}

/// The commit jj names `main@origin` in the repository at `root`, read
/// without the import a snapshot of the working copy runs.
fn jj_remote_main(fixture: &Fixture, root: &str) -> String {
    let args = [
        "--ignore-working-copy",
        "log",
        "--no-graph",
        "-r",
        "main@origin",
        "-T",
        "commit_id",
    ];
    fixture.run(Path::new(root), "jj", &args)
}

#[test]
fn a_failed_import_after_the_fast_forward_leaves_the_task_landed() {
    let fixture = Fixture::new();
    let mut job = fixture.job("app", Vcs::Jj, "ta-2");
    let parent = job.binding.parent.clone();
    // A `jj` that fails every command fails the import after the push.
    let broken = fixture.temp.0.join("broken-jj");
    std::fs::write(
        &broken,
        "#!/bin/sh\necho \"the operation log is locked\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&broken, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let jj = std::mem::replace(&mut job.tools.jj, broken);
    let imports = Imports::default();

    let report = block_on(land(&job, None, &imports));
    let commit = fixture.remote_ref("refs/heads/main").unwrap();
    assert_ne!(commit, parent);
    assert_eq!(
        report,
        TaskReport {
            task: "ta-2".into(),
            state: TaskState::Landed,
            landed: Some(TaskLanded {
                repository: job.binding.repository.clone(),
                target: "refs/heads/main".into(),
                commit: commit.clone(),
                signer: fixture.signer.fingerprint.clone(),
            }),
            stopped: None,
        }
    );
    assert!(imports.owes(&job.root));
    assert_eq!(jj_remote_main(&fixture, &job.root), parent);

    // An import that fails again stays owed.
    block_on(imports.settle(&job.tools, &job.root));
    assert!(imports.owes(&job.root));

    // The next operation on the repository imports the landed commit.
    job.tools.jj = jj;
    block_on(imports.settle(&job.tools, &job.root));
    assert!(!imports.owes(&job.root));
    assert_eq!(jj_remote_main(&fixture, &job.root), commit);
}

#[test]
fn only_a_key_of_the_signers_file_verifies() {
    let fixture = Fixture::new();
    let payload = b"tree 0\n\nmessage\n";
    let tools = fixture.registry.tools();
    let state = fixture.temp.0.as_path();
    let signature = fixture.signer.sign(payload);
    let check = |signers: Option<&Path>, payload: &[u8], signature: &str| {
        block_on(verify(
            tools,
            state,
            signers,
            payload,
            signature,
            "reviewer@example.com",
        ))
    };
    let signers = Some(fixture.signer.public.as_path());
    assert_eq!(
        check(signers, payload, &signature),
        Ok(fixture.signer.fingerprint.clone())
    );

    // Another key, an altered payload, no signers file and a file that
    // holds no key all fail.
    let other = Signer::new("intruder@example.com");
    let error = check(signers, payload, &other.sign(payload)).unwrap_err();
    assert!(error.contains("not good"), "{error}");
    assert!(check(signers, b"tree 1\n\nmessage\n", &signature).is_err());
    let error = check(None, payload, &signature).unwrap_err();
    assert!(error.contains("--signers-file"), "{error}");
    let junk = fixture.temp.0.join("junk.asc");
    std::fs::write(&junk, "no key\n").unwrap();
    let error = check(Some(&junk), payload, &signature).unwrap_err();
    assert!(error.contains("cannot be read"), "{error}");

    // A file with both keys accepts either signer with its own email.
    let both = fixture.temp.0.join("both.asc");
    let mut keys = std::fs::read(&fixture.signer.public).unwrap();
    keys.extend(std::fs::read(&other.public).unwrap());
    std::fs::write(&both, keys).unwrap();
    let signature = other.sign(payload);
    let committer = "intruder@example.com";
    assert_eq!(
        block_on(verify(
            tools,
            state,
            Some(&both),
            payload,
            &signature,
            committer
        )),
        Ok(other.fingerprint.clone())
    );
    // Every scratch directory is gone.
    let left = std::fs::read_dir(state)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("landing-"))
        .count();
    assert_eq!(left, 0);
}

#[test]
fn the_committer_email_must_be_a_user_id_of_the_signing_key() {
    let fixture = Fixture::new();
    let payload = b"tree 0\n\nmessage\n";
    let tools = fixture.registry.tools();
    let state = fixture.temp.0.as_path();
    let signer = &fixture.signer;
    signer.add_user("Reviewer (work) <Work@Example.com>", false);
    signer.add_user("Reviewer <gone@example.com>", true);
    let other = Signer::new("other@example.com");
    let both = fixture.temp.0.join("both.asc");
    let mut keys = std::fs::read(&signer.public).unwrap();
    keys.extend(std::fs::read(&other.public).unwrap());
    std::fs::write(&both, keys).unwrap();
    let signature = signer.sign(payload);
    let check = |committer: &str| {
        block_on(verify(
            tools,
            state,
            Some(&both),
            payload,
            &signature,
            committer,
        ))
    };

    // Any usable user ID of the key passes, whatever its case.
    for committer in ["reviewer@example.com", "work@example.com"] {
        assert_eq!(
            check(committer),
            Ok(signer.fingerprint.clone()),
            "{committer}"
        );
    }
    // A revoked user ID, an email of another listed key and an unknown one
    // fail, and the reason names the email and the key.
    for committer in [
        "gone@example.com",
        "other@example.com",
        "stranger@example.com",
    ] {
        let error = check(committer).unwrap_err();
        assert!(error.contains(committer), "{error}");
        assert!(error.contains(&signer.fingerprint), "{error}");
    }

    // Before a signature, any key of the file may hold the email.
    let start =
        |committer: &str| block_on(identity::check_committer(tools, state, &both, committer));
    assert_eq!(start("other@example.com"), Ok(()));
    assert_eq!(start("WORK@example.com"), Ok(()));
    let error = start("gone@example.com").unwrap_err();
    assert!(error.contains("any key in the signers file"), "{error}");
    let junk = fixture.temp.0.join("junk.asc");
    std::fs::write(&junk, "no key\n").unwrap();
    let error = block_on(identity::check_committer(
        tools,
        state,
        &junk,
        "other@example.com",
    ));
    assert!(error.unwrap_err().contains("cannot be read"));
    let left = std::fs::read_dir(state)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("landing-"))
        .count();
    assert_eq!(left, 0);
}

#[test]
fn the_status_needs_exactly_one_good_signature() {
    let good = "[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG 88D9 Signer\n[GNUPG:] VALIDSIG SUB 2026-12-28 1 0 4 0 22 10 00 PRIMARY\n";
    assert_eq!(signer(good), Ok("PRIMARY".to_owned()));
    let twice = format!("{good}{good}");
    assert!(signer(&twice).unwrap_err().contains("2 signatures"));
    let expired = good.replace("GOODSIG", "EXPKEYSIG");
    assert!(signer(&expired).unwrap_err().contains("EXPKEYSIG"));
    let text_class = good.replace(" 00 ", " 01 ");
    assert!(signer(&text_class).is_err());
    assert!(signer("").is_err());
}

#[test]
fn a_github_remote_names_its_repository() {
    for url in [
        "git@github.com:bippsoft/angelia.git",
        "ssh://git@github.com/bippsoft/angelia",
        "https://github.com/bippsoft/angelia.git",
        "https://github.com/bippsoft/angelia/",
    ] {
        assert_eq!(
            github_path(url).as_deref(),
            Some("bippsoft/angelia"),
            "{url}"
        );
    }
    for url in [
        "/srv/git/angelia.git",
        "https://gitlab.com/bippsoft/angelia.git",
        "https://github.com/bippsoft",
        "https://github.com/a/b/c",
    ] {
        assert_eq!(github_path(url), None, "{url}");
    }
}
