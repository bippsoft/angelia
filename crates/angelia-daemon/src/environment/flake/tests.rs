//! devShell builds in temporary git repositories, with a script standing in
//! for `nix`. The script records each call, prints the output of
//! `nix print-dev-env --json` from a file, links the profile it is given,
//! and fails while a `fail` file exists. The NixOS VM test builds a real
//! devShell.

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use std::sync::Mutex as StdMutex;

use angelia_protocol::error_code;
use angelia_protocol::repository::Vcs;

use super::*;
use crate::repository::tests::TempDir;

const GIT_USER: &str = "[user]\n\tname = Test\n\temail = test@example.com\n";

/// What `nix print-dev-env --json` prints for the fixture.
const DEV_ENV: &str = r#"{
  "bashFunctions": {"shellHook": "echo hi"},
  "variables": {
    "FIXTURE": {"type": "exported", "value": "from the flake"},
    "HOME": {"type": "exported", "value": "/homeless-shelter"},
    "NIX_BUILD_TOP": {"type": "exported", "value": "/build"},
    "PATH": {"type": "exported", "value": "/path-not-set"},
    "SHELL": {"type": "var", "value": "/bin/sh"},
    "outputs": {"type": "array", "value": ["out"]},
    "out": {"type": "exported", "value": "/nix/store/0000-shell-env"}
  }
}"#;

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
    shells: DevShells,
    workspace: Workspace,
}

impl Fixture {
    /// A git repository holding `flake.nix`, `flake.lock` and
    /// `nix/shell.nix`, committed as the task base.
    fn new() -> Self {
        let temp = TempDir::new();
        std::fs::write(temp.0.join(".gitconfig"), GIT_USER).unwrap();
        let stub = temp.dir("stub");
        let nix = stub.join("nix");
        let script = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> {dir}/calls\n\
             profile=\n\
             while [ $# -gt 0 ]; do [ \"$1\" = --profile ] && profile=\"$2\"; shift; done\n\
             if [ -e {dir}/fail ]; then\n\
             i=0; while [ $i -lt 50 ]; do echo \"line $i\" >&2; i=$((i+1)); done\n\
             echo 'error: boom' >&2; exit 1\n\
             fi\n\
             echo 'evaluating flake' >&2\n\
             if [ -n \"$profile\" ]; then ln -sfn {dir} \"$profile\"; fi\n\
             cat {dir}/env.json\n",
            dir = stub.display()
        );
        std::fs::write(&nix, script).unwrap();
        std::fs::set_permissions(&nix, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(stub.join("env.json"), DEV_ENV).unwrap();

        let tools = Tools {
            home: Some(temp.0.clone()),
            ..Tools::default()
        };
        let repo = temp.dir("app");
        std::fs::create_dir_all(repo.join("nix")).unwrap();
        std::fs::write(repo.join("flake.nix"), "{ outputs = _: { }; }\n").unwrap();
        std::fs::write(repo.join("flake.lock"), "{\"version\": 7}\n").unwrap();
        std::fs::write(repo.join("nix/shell.nix"), "{ }\n").unwrap();
        let fixture = Self {
            shells: DevShells::new(&temp.0.join("state"), nix),
            workspace: Workspace {
                task: "ta-1".into(),
                repository: "re-1".into(),
                vcs: Vcs::Git,
                path: repo.to_str().unwrap().to_owned(),
                base: String::new(),
            },
            tools,
            temp,
        };
        fixture.git(&["init", "-q"]);
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-q", "-m", "one"]);
        let base = fixture.git(&["rev-parse", "HEAD"]);
        Self {
            workspace: Workspace {
                base,
                ..fixture.workspace.clone()
            },
            ..fixture
        }
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.workspace.path)
            .env("HOME", &self.temp.0)
            .env("XDG_CONFIG_HOME", self.temp.0.join(".config"))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, file: &str, contents: &str) {
        std::fs::write(Path::new(&self.workspace.path).join(file), contents).unwrap();
    }

    /// Resolves the devShell, which must exist, and returns it with every
    /// status sent.
    fn resolve(
        &self,
        shell: Option<&str>,
        rebuild: bool,
    ) -> Result<(ResolvedEnvironment, FlakeShell, Vec<EnvironmentStatus>), EnvironmentError> {
        let sent = StdMutex::new(Vec::new());
        let status = |status: &EnvironmentStatus| sent.lock().unwrap().push(status.clone());
        let resolved =
            block_on(
                self.shells
                    .resolve(&self.tools, &self.workspace, shell, rebuild, &status),
            )?;
        let (environment, flake) = resolved.expect("the workspace has a flake");
        Ok((environment, flake, sent.into_inner().unwrap()))
    }

    fn ready(&self, shell: Option<&str>, rebuild: bool) -> (ResolvedEnvironment, FlakeShell) {
        let (environment, flake, _) = self.resolve(shell, rebuild).unwrap();
        (environment, flake)
    }

    /// The arguments of every call of the stub, one line each.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.temp.0.join("stub/calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn output(&self, shell: &str) -> String {
        format!("devShells.{}.{shell}", system())
    }
}

/// The variables the fixture's shell sets, with the daemon's `PATH`, since
/// the shell sets none of its own.
fn expected() -> BTreeMap<String, String> {
    let mut expected = BTreeMap::from([
        ("FIXTURE".to_owned(), "from the flake".to_owned()),
        ("out".to_owned(), "/nix/store/0000-shell-env".to_owned()),
    ]);
    if let Ok(path) = std::env::var("PATH")
        && !path.is_empty()
    {
        expected.insert("PATH".to_owned(), path);
    }
    expected
}

#[test]
fn a_build_is_cached_and_a_hit_runs_no_nix() {
    let fixture = Fixture::new();
    let (built, flake, sent) = fixture.resolve(None, false).unwrap();
    assert_eq!(built.source, EnvironmentSource::Flake);
    assert_eq!(flake.shell, fixture.output("default"));
    assert_eq!(flake.lock, Some(hex_sha256(b"{\"version\": 7}\n")));
    assert!(!flake.cache_hit && !flake.lock_drift, "{flake:?}");
    let states: Vec<EnvironmentState> = sent.iter().map(|status| status.state).collect();
    assert_eq!(
        states.first(),
        Some(&EnvironmentState::Building),
        "{sent:?}"
    );
    assert_eq!(states.last(), Some(&EnvironmentState::Ready), "{sent:?}");
    assert_eq!(sent.last().unwrap().log, ["evaluating flake"]);

    // The variables of the sandbox, a `PATH` no input set and the
    // variables that are not exported stay out.
    assert_eq!(built.set, expected());
    assert!(built.unset.is_empty());

    let calls = fixture.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    assert!(
        call.contains("print-dev-env --json --no-write-lock-file"),
        "{call}"
    );
    let installable = format!("{}#{}", fixture.workspace.path, fixture.output("default"));
    assert!(call.ends_with(&installable), "{call}");
    let state = fixture.temp.0.join("state").join(DIR);
    let entries: Vec<PathBuf> = std::fs::read_dir(&state)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let key = entries[0].file_stem().unwrap().to_str().unwrap();
    assert!(
        call.contains(&format!("--profile {}", state.join(key).display())),
        "{call}"
    );
    let mode = std::fs::metadata(&entries[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let (hit, hit_flake, sent) = fixture.resolve(None, false).unwrap();
    assert_eq!(fixture.calls().len(), 1, "a cache hit ran nix");
    assert!(hit_flake.cache_hit, "{hit_flake:?}");
    assert_eq!(hit_flake.build_ms, flake.build_ms);
    assert_eq!(hit.set, expected());
    assert!(sent.is_empty(), "{sent:?}");

    let (_, rebuilt) = fixture.ready(None, true);
    assert!(!rebuilt.cache_hit, "{rebuilt:?}");
    assert_eq!(fixture.calls().len(), 2);
}

#[test]
fn the_shell_path_goes_before_the_daemon_path() {
    let variables = BTreeMap::from([("PATH".to_owned(), "/nix/store/0000-cargo/bin".to_owned())]);
    let resolved = resolved(EnvironmentSource::Flake, variables);
    let path = &resolved.set["PATH"];
    assert!(path.starts_with("/nix/store/0000-cargo/bin"), "{path}");
    if let Ok(inherited) = std::env::var("PATH")
        && !inherited.is_empty()
    {
        assert_eq!(*path, format!("/nix/store/0000-cargo/bin:{inherited}"));
    }
}

#[test]
fn a_change_to_flake_nix_alone_rebuilds_the_shell() {
    let fixture = Fixture::new();
    fixture.ready(None, false);
    fixture.write("flake.nix", "{ outputs = _: { x = 1; }; }\n");
    let (_, rebuilt) = fixture.ready(None, false);
    assert!(!rebuilt.cache_hit && !rebuilt.lock_drift, "{rebuilt:?}");
    assert_eq!(fixture.calls().len(), 2);
    assert!(fixture.ready(None, false).1.cache_hit);
}

#[test]
fn the_key_covers_tracked_nix_files_and_the_shell() {
    let fixture = Fixture::new();
    fixture.ready(None, false);
    // Untracked files are invisible to the flake, so they keep the key.
    fixture.write("extra.nix", "{ }\n");
    assert!(fixture.ready(None, false).1.cache_hit);
    assert_eq!(fixture.calls().len(), 1);

    fixture.write("nix/shell.nix", "{ x = 1; }\n");
    assert!(!fixture.ready(None, false).1.cache_hit);
    assert_eq!(fixture.calls().len(), 2);

    let (_, named) = fixture.ready(Some("ci"), false);
    assert!(!named.cache_hit, "{named:?}");
    assert_eq!(named.shell, fixture.output("ci"));
    let calls = fixture.calls();
    assert!(
        calls[2].ends_with(&format!("#{}", fixture.output("ci"))),
        "{calls:?}"
    );
    assert!(fixture.ready(Some("ci"), false).1.cache_hit);
}

#[test]
fn a_failed_build_is_refused_with_its_last_lines_and_is_not_cached() {
    let fixture = Fixture::new();
    std::fs::write(fixture.temp.0.join("stub/fail"), "").unwrap();
    let sent = StdMutex::new(Vec::new());
    let status = |status: &EnvironmentStatus| sent.lock().unwrap().push(status.clone());
    let error =
        block_on(
            fixture
                .shells
                .resolve(&fixture.tools, &fixture.workspace, None, false, &status),
        )
        .unwrap_err();
    let EnvironmentError::Build(failed) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(failed.state, EnvironmentState::Failed, "{failed:?}");
    assert!(
        failed.error.as_deref().unwrap().contains("failed"),
        "{failed:?}"
    );
    assert_eq!(failed.log.len(), LOG_LINES);
    assert_eq!(failed.log.first().map(String::as_str), Some("line 11"));
    assert_eq!(failed.log.last().map(String::as_str), Some("error: boom"));
    assert_eq!(sent.into_inner().unwrap().last(), Some(failed.as_ref()));
    let object = error.to_error_object();
    assert_eq!(object.code, error_code::ENVIRONMENT_REFUSED);
    assert_eq!(object.data.unwrap()["state"], "failed");

    std::fs::remove_file(fixture.temp.0.join("stub/fail")).unwrap();
    let (_, ready) = fixture.ready(None, false);
    assert!(!ready.cache_hit, "{ready:?}");
    assert_eq!(fixture.calls().len(), 2);
}

#[test]
fn lock_drift_compares_the_lock_with_the_task_base() {
    let fixture = Fixture::new();
    fixture.write("flake.lock", "{\"version\": 7, \"nodes\": {}}\n");
    let (_, drifted) = fixture.ready(None, false);
    assert!(drifted.lock_drift, "{drifted:?}");

    // Without a lock file nothing is pinned, so nothing is cached.
    std::fs::remove_file(Path::new(&fixture.workspace.path).join("flake.lock")).unwrap();
    let (_, unlocked) = fixture.ready(None, false);
    assert!(
        unlocked.lock_drift && unlocked.lock.is_none(),
        "{unlocked:?}"
    );
    fixture.ready(None, false);
    let calls = fixture.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(!calls[2].contains("--profile"), "{calls:?}");
}

#[test]
fn an_untracked_lock_is_not_cached() {
    let fixture = Fixture::new();
    fixture.git(&["rm", "-q", "--cached", "flake.lock"]);
    fixture.ready(None, false);
    fixture.ready(None, false);
    assert_eq!(fixture.calls().len(), 2);
}

#[test]
fn a_workspace_without_a_flake_does_not_use_this_source() {
    let fixture = Fixture::new();
    std::fs::remove_file(Path::new(&fixture.workspace.path).join("flake.nix")).unwrap();
    let resolved =
        block_on(
            fixture
                .shells
                .resolve(&fixture.tools, &fixture.workspace, None, false, &|_| {}),
        )
        .unwrap();
    assert!(resolved.is_none());
    assert!(fixture.calls().is_empty());
}

#[test]
fn the_system_names_the_architecture_and_the_kernel() {
    let system = system();
    assert!(
        [
            "x86_64-linux",
            "aarch64-linux",
            "x86_64-darwin",
            "aarch64-darwin"
        ]
        .contains(&system.as_str()),
        "{system}"
    );
}
