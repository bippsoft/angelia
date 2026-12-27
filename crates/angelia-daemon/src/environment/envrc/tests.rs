//! `.envrc` approvals and loading against the `direnv` on `PATH`, which the
//! devShell and the nextest check take from `daemon-tools`. Each test runs
//! `direnv` with its temporary directory as the home directory, so the
//! allow list it writes stays there.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;

use angelia_protocol::error_code;
use angelia_protocol::repository::Vcs;

use super::*;
use crate::repository::tests::TempDir;

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct Fixture {
    temp: TempDir,
    tools: Tools,
    approvals: Approvals,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new();
        let tools = Tools {
            home: Some(temp.0.clone()),
            ..Tools::default()
        };
        Self {
            approvals: Approvals::load(&temp.0.join("state")).unwrap(),
            tools,
            temp,
        }
    }

    /// A workspace of the task `task` in the repository `repository`, whose
    /// `.envrc` holds `envrc`.
    fn workspace(&self, task: &str, repository: &str, envrc: &str) -> Workspace {
        let dir = self.temp.dir(task);
        std::fs::write(dir.join(NAME), envrc).unwrap();
        Workspace {
            task: task.into(),
            repository: repository.into(),
            vcs: Vcs::Git,
            path: dir.to_str().unwrap().to_owned(),
            base: "0".repeat(40),
        }
    }

    fn resolve(&self, workspace: &Workspace) -> Result<ResolvedEnvironment, EnvironmentError> {
        block_on(self.approvals.resolve(&self.tools, workspace))
            .map(|found| found.expect("an .envrc"))
    }

    fn approve(&self, workspace: &Workspace) {
        let hash = sha256(&std::fs::read(Path::new(&workspace.path).join(NAME)).unwrap());
        block_on(self.approvals.approve(workspace, &hash)).unwrap();
    }

    /// `program` in `dir` with the same home and the same direnv state
    /// removed as the daemon runs `direnv`.
    fn command(&self, program: &str, dir: &Path) -> tokio::process::Command {
        let home = &self.temp.0;
        let mut command = tokio::process::Command::new(program);
        command
            .current_dir(dir)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_STATE_HOME", home.join(".local/state"));
        for name in DIRENV_STATE {
            command.env_remove(name);
        }
        command
    }
}

fn unapproved(error: EnvironmentError) -> EnvrcApprovalRequest {
    match error {
        EnvironmentError::Unapproved(request) => *request,
        other => panic!("expected an approval request, got {other}"),
    }
}

#[test]
fn an_envrc_without_an_approval_is_refused_and_never_run() {
    let fixture = Fixture::new();
    let envrc = "touch ran\nexport FOO=bar\n";
    let workspace = fixture.workspace("ta-1", "re-1", envrc);
    let error = fixture.resolve(&workspace).unwrap_err();
    let object = error.to_error_object();
    assert_eq!(object.code, error_code::ENVRC_UNAPPROVED);
    let request = unapproved(error);
    assert_eq!(
        request,
        EnvrcApprovalRequest {
            task: "ta-1".into(),
            repository: "re-1".into(),
            path: format!("{}/.envrc", workspace.path),
            sha256: sha256(envrc.as_bytes()),
            content: envrc.to_owned(),
        }
    );
    assert_eq!(object.data, Some(serde_json::to_value(&request).unwrap()));
    assert!(!Path::new(&workspace.path).join("ran").exists());
    // Nothing reached direnv's allow list either.
    assert!(!fixture.temp.0.join(".local/share/direnv/allow").exists());
}

#[test]
fn an_approved_envrc_loads_its_environment_and_the_approval_is_kept() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", "export FOO=bar\nPATH_add bin\n");
    fixture.approve(&workspace);
    let environment = fixture.resolve(&workspace).unwrap();
    assert_eq!(environment.source, EnvironmentSource::Envrc);
    assert_eq!(environment.set["FOO"], "bar");
    assert!(
        environment.set["PATH"].starts_with(&format!("{}/bin:", workspace.path)),
        "{environment:?}"
    );
    assert_eq!(
        environment.set["DIRENV_FILE"],
        format!("{}/.envrc", workspace.path)
    );
    let described = environment.describe("ta-1".into());
    assert!(described.set.contains(&"FOO".to_owned()), "{described:?}");

    let file = fixture.temp.0.join("state").join(FILE);
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let reloaded = Approvals::load(&fixture.temp.0.join("state")).unwrap();
    let hash = sha256(b"export FOO=bar\nPATH_add bin\n");
    assert!(reloaded.is_approved(&"re-1".into(), &hash));
    // A repeated approval stores the hash once.
    block_on(reloaded.approve(&workspace, &hash)).unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({"repositories": [{"repository": "re-1", "sha256": [hash]}]})
    );
}

#[test]
fn an_edited_envrc_needs_a_new_approval() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", "export FOO=bar\n");
    fixture.approve(&workspace);
    fixture.resolve(&workspace).unwrap();

    let edited = "export FOO=bar\ntouch ran\n";
    std::fs::write(Path::new(&workspace.path).join(NAME), edited).unwrap();
    let request = unapproved(fixture.resolve(&workspace).unwrap_err());
    assert_eq!(request.sha256, sha256(edited.as_bytes()));
    assert_eq!(request.content, edited);
    assert!(!Path::new(&workspace.path).join("ran").exists());

    // Approving the new content lets it run, and the old content stays
    // approved.
    fixture.approve(&workspace);
    fixture.resolve(&workspace).unwrap();
    assert!(Path::new(&workspace.path).join("ran").exists());
    std::fs::write(Path::new(&workspace.path).join(NAME), "export FOO=bar\n").unwrap();
    assert_eq!(fixture.resolve(&workspace).unwrap().set["FOO"], "bar");
}

#[test]
fn an_approval_names_the_hash_of_the_file_as_it_is() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", "export FOO=bar\n");
    let stale = sha256(b"export FOO=old\n");
    let error = block_on(fixture.approvals.approve(&workspace, &stale)).unwrap_err();
    assert!(matches!(error, EnvironmentError::Refused(_)), "{error}");
    assert_eq!(
        error.to_error_object().code,
        error_code::ENVIRONMENT_REFUSED
    );
    assert!(!fixture.approvals.is_approved(&"re-1".into(), &stale));
    assert!(!fixture.temp.0.join("state").join(FILE).exists());

    std::fs::remove_file(Path::new(&workspace.path).join(NAME)).unwrap();
    let error = block_on(fixture.approvals.approve(&workspace, &stale)).unwrap_err();
    assert!(error.to_string().contains("has no .envrc"), "{error}");
}

#[test]
fn approvals_are_kept_per_repository() {
    let fixture = Fixture::new();
    let envrc = "export FOO=bar\n";
    let first = fixture.workspace("ta-1", "re-1", envrc);
    let second = fixture.workspace("ta-2", "re-2", envrc);
    fixture.approve(&first);
    fixture.resolve(&first).unwrap();
    let request = unapproved(fixture.resolve(&second).unwrap_err());
    assert_eq!(request.repository, "re-2".into());

    // Another task of the same repository is a new path with the same
    // content, and the approval carries over.
    let third = fixture.workspace("ta-3", "re-1", envrc);
    assert_eq!(fixture.resolve(&third).unwrap().set["FOO"], "bar");
}

#[test]
fn the_environment_matches_direnv_in_the_same_worktree() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace(
        "ta-1",
        "re-1",
        "export FOO='two words'\nPATH_add bin\nunset XDG_STATE_HOME\n",
    );
    fixture.approve(&workspace);
    let environment = fixture.resolve(&workspace).unwrap();
    assert!(
        environment.unset.contains("XDG_STATE_HOME"),
        "{environment:?}"
    );

    // The same base environment for both, which holds the variable the
    // `.envrc` removes. The daemon's process gets the resolved change
    // applied. The user's shell evaluates `direnv export bash` in the same
    // worktree, as the shell hook of direnv does.
    let dir = Path::new(&workspace.path);
    let mut daemon = fixture.command("env", dir);
    daemon.arg("-0");
    environment.apply(&mut daemon);
    let mut shell = fixture.command("bash", dir);
    shell.args(["-c", r#"eval "$(direnv export bash)" && exec env -0"#]);

    let daemon = variables(daemon);
    assert_eq!(daemon["FOO"], "two words");
    assert!(!daemon.contains_key("XDG_STATE_HOME"));
    assert_eq!(daemon, variables(shell));
}

/// The environment `command`, which runs `env -0`, prints.
fn variables(mut command: tokio::process::Command) -> BTreeMap<String, String> {
    let output = block_on(async { command.output().await }).unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .split('\0')
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        // A shell keeps these for itself, and a child of the daemon gets
        // them from its own shell if it starts one.
        .filter(|(name, _)| !["_", "PWD", "OLDPWD", "SHLVL"].contains(&name.as_str()))
        .collect()
}

#[test]
fn a_failing_envrc_is_refused_with_direnv_s_error() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", "echo broken >&2\nexit 3\n");
    fixture.approve(&workspace);
    let error = fixture.resolve(&workspace).unwrap_err();
    let message = error.to_string();
    assert!(
        message.starts_with("`direnv export json` failed"),
        "{message}"
    );
    assert!(message.contains("broken"), "{message}");
    assert!(!message.contains('\u{1b}'), "{message}");
    assert_eq!(
        error.to_error_object().code,
        error_code::ENVIRONMENT_REFUSED
    );
}

#[test]
fn a_missing_direnv_is_named_as_the_cause() {
    let mut fixture = Fixture::new();
    fixture.tools.direnv = PathBuf::from("angelia-no-such-direnv");
    let workspace = fixture.workspace("ta-1", "re-1", "export FOO=bar\n");
    fixture.approve(&workspace);
    let error = fixture.resolve(&workspace).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "`direnv allow {}/.envrc` failed: the daemon cannot find `angelia-no-such-direnv` to run, so put direnv on its PATH",
            workspace.path
        )
    );
}

#[test]
fn a_workspace_without_an_envrc_has_none() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", "");
    std::fs::remove_file(Path::new(&workspace.path).join(NAME)).unwrap();
    let found = block_on(fixture.approvals.resolve(&fixture.tools, &workspace)).unwrap();
    assert_eq!(found, None);
}

#[test]
fn a_large_or_binary_envrc_is_refused_before_it_is_hashed_for_approval() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ta-1", "re-1", &"#".repeat(MAX_BYTES + 1));
    let error = fixture.resolve(&workspace).unwrap_err();
    assert!(error.to_string().contains("more than the 65536"), "{error}");
    std::fs::write(Path::new(&workspace.path).join(NAME), b"export A=\xff\n").unwrap();
    let error = fixture.resolve(&workspace).unwrap_err();
    assert!(error.to_string().ends_with("is not UTF-8"), "{error}");
}

#[test]
fn direnv_output_parses_into_changes() {
    let environment = parse_export(r#"{"FOO": "bar", "EDITOR": null}"#).unwrap();
    assert_eq!(
        environment.set,
        BTreeMap::from([("FOO".to_owned(), "bar".to_owned())])
    );
    assert_eq!(environment.unset, BTreeSet::from(["EDITOR".to_owned()]));
    assert_eq!(parse_export("").unwrap().set, BTreeMap::new());
    assert!(parse_export("[1]").is_err());
    assert_eq!(
        plain("\u{1b}[31mdirenv: error .envrc is blocked\u{1b}[0m\n"),
        "direnv: error .envrc is blocked"
    );
    assert_eq!(
        sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}
