//! Generated fallback flakes in a temporary state directory, with a script
//! standing in for `nix`. The script records each call, prints the output
//! of `nix print-dev-env --json` from a file and links the profile it is
//! given. The NixOS VM test builds a real fallback shell offline.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Mutex as StdMutex;

use angelia_protocol::environment::EnvironmentState;
use angelia_protocol::error_code;
use angelia_protocol::repository::Vcs;

use super::*;
use crate::repository::tests::TempDir;

/// What `nix print-dev-env --json` prints for the fixture.
const DEV_ENV: &str = r#"{
  "bashFunctions": {},
  "variables": {
    "HOME": {"type": "exported", "value": "/homeless-shelter"},
    "PATH": {"type": "exported", "value": "/nix/store/0000-hello/bin"}
  }
}"#;

/// The nixpkgs the fixture's daemon was built with.
pub(crate) const PINNED: &str = "/nix/store/00000000000000000000000000000000-source";

/// Writes a stand-in for `nix` into `dir` and returns its path. It records
/// each call in `dir/calls`.
pub(crate) fn stub_nix(dir: &Path) -> PathBuf {
    let nix = dir.join("nix");
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> {dir}/calls\n\
         profile=\n\
         while [ $# -gt 0 ]; do [ \"$1\" = --profile ] && profile=\"$2\"; shift; done\n\
         echo 'evaluating flake' >&2\n\
         if [ -n \"$profile\" ]; then ln -sfn {dir} \"$profile\"; fi\n\
         cat {dir}/env.json\n",
        dir = dir.display()
    );
    std::fs::write(&nix, script).unwrap();
    std::fs::set_permissions(&nix, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("env.json"), DEV_ENV).unwrap();
    nix
}

pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// A workspace holding only a `README`, with a daemon state directory
/// beside it.
pub(crate) struct Fixture {
    pub temp: TempDir,
    pub shells: DevShells,
    pub fallback: Fallback,
    pub workspace: Workspace,
}

impl Fixture {
    pub fn new() -> Self {
        let temp = TempDir::new();
        let nix = stub_nix(&temp.dir("stub"));
        let repo = temp.dir("app");
        std::fs::write(repo.join("README"), "one\n").unwrap();
        let state = temp.0.join("state");
        Self {
            shells: DevShells::new(&state, nix),
            fallback: Fallback::new(&state, Some(PINNED.to_owned())),
            workspace: Workspace {
                task: "ta-1".into(),
                repository: "re-1".into(),
                vcs: Vcs::Git,
                path: repo.to_str().unwrap().to_owned(),
                base: String::new(),
            },
            temp,
        }
    }

    fn resolve(
        &self,
        packages: &[&str],
        rebuild: bool,
    ) -> Result<(ResolvedEnvironment, FlakeShell, Vec<EnvironmentStatus>), EnvironmentError> {
        let packages: Vec<String> = packages.iter().map(|&package| package.to_owned()).collect();
        let sent = StdMutex::new(Vec::new());
        let status = |status: &EnvironmentStatus| sent.lock().unwrap().push(status.clone());
        let (environment, flake) = block_on(self.fallback.resolve(
            &self.shells,
            &self.workspace,
            &packages,
            rebuild,
            &status,
        ))?;
        Ok((environment, flake, sent.into_inner().unwrap()))
    }

    /// The arguments of every call of the stub, one line each.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.temp.0.join("stub/calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Every generated flake, sorted.
    fn generated(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(self.temp.0.join("state").join(DIR)) else {
            return Vec::new();
        };
        let mut flakes: Vec<PathBuf> = entries
            .map(|entry| entry.unwrap().path().join(FILE))
            .collect();
        flakes.sort();
        flakes
    }

    /// The names in the workspace, sorted.
    fn workspace_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.workspace.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn output() -> String {
    format!("devShells.{}.default", flake::system())
}

#[test]
fn a_fallback_is_generated_outside_the_workspace_and_cached() {
    let fixture = Fixture::new();
    let (built, flake, sent) = fixture
        .resolve(&["hello", "python3Packages.requests"], false)
        .unwrap();
    assert_eq!(built.source, EnvironmentSource::Fallback);
    assert!(
        built.set["PATH"].starts_with("/nix/store/0000-hello/bin"),
        "{built:?}"
    );
    assert!(!built.set.contains_key("HOME"), "{built:?}");
    assert_eq!(
        flake,
        FlakeShell {
            shell: output(),
            lock: None,
            lock_drift: false,
            cache_hit: false,
            build_ms: flake.build_ms,
        }
    );
    assert!(
        sent.iter()
            .all(|status| status.source == EnvironmentSource::Fallback),
        "{sent:?}"
    );
    assert_eq!(
        sent.first().map(|status| status.state),
        Some(EnvironmentState::Building)
    );
    assert_eq!(
        sent.last().map(|status| status.state),
        Some(EnvironmentState::Ready)
    );

    assert_eq!(fixture.workspace_files(), ["README"]);
    let generated = fixture.generated();
    assert_eq!(generated.len(), 1, "{generated:?}");
    let text = std::fs::read_to_string(&generated[0]).unwrap();
    assert!(
        text.contains(&format!("inputs.nixpkgs.url = \"path:{PINNED}\";")),
        "{text}"
    );
    assert!(
        text.contains("pkgs.\"python3Packages\".\"requests\""),
        "{text}"
    );
    let mode = std::fs::metadata(&generated[0])
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    let calls = fixture.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let dir = generated[0].parent().unwrap();
    let key = dir.file_name().unwrap().to_str().unwrap();
    let call = &calls[0];
    assert!(
        call.contains("print-dev-env --json --no-write-lock-file"),
        "{call}"
    );
    assert!(
        call.ends_with(&format!("path:{}#{}", dir.display(), output())),
        "{call}"
    );
    let profile = fixture.temp.0.join("state").join(flake::DIR).join(key);
    assert!(
        call.contains(&format!("--profile {}", profile.display())),
        "{call}"
    );

    let (hit, hit_flake, sent) = fixture
        .resolve(&["hello", "python3Packages.requests"], false)
        .unwrap();
    assert_eq!(fixture.calls().len(), 1, "a cache hit ran nix");
    assert!(hit_flake.cache_hit, "{hit_flake:?}");
    assert_eq!(hit_flake.build_ms, flake.build_ms);
    assert_eq!(hit.set, built.set);
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn an_edit_to_the_generated_flake_does_not_last() {
    let fixture = Fixture::new();
    fixture.resolve(&["hello"], false).unwrap();
    let generated = fixture.generated();
    let original = std::fs::read_to_string(&generated[0]).unwrap();
    std::fs::write(&generated[0], "{ outputs = _: { }; }\n").unwrap();

    // A hit reads nothing of the flake, and a build writes it again first.
    assert!(fixture.resolve(&["hello"], false).unwrap().1.cache_hit);
    let (_, rebuilt, _) = fixture.resolve(&["hello"], true).unwrap();
    assert!(!rebuilt.cache_hit, "{rebuilt:?}");
    assert_eq!(std::fs::read_to_string(&generated[0]).unwrap(), original);
    assert_eq!(fixture.calls().len(), 2);
}

#[test]
fn other_packages_generate_another_flake() {
    let fixture = Fixture::new();
    fixture.resolve(&["hello"], false).unwrap();
    let (_, other, _) = fixture.resolve(&["hello", "jq"], false).unwrap();
    assert!(!other.cache_hit, "{other:?}");
    assert_eq!(fixture.generated().len(), 2);
    assert!(fixture.resolve(&["hello"], false).unwrap().1.cache_hit);
    assert_eq!(fixture.calls().len(), 2);
}

#[test]
fn a_daemon_without_a_usable_nixpkgs_refuses_the_fallback() {
    let fixture = Fixture::new();
    let state = fixture.temp.0.join("state");
    for (nixpkgs, needle) in [
        (None, NIXPKGS),
        (Some(""), NIXPKGS),
        (Some("nix/store/x-source"), "absolute"),
        (Some("/nix/store/x-source?dir=y"), "absolute"),
        (Some("/nix/store/x\"-source"), "absolute"),
    ] {
        let fallback = Fallback::new(&state, nixpkgs.map(str::to_owned));
        let error =
            block_on(fallback.resolve(&fixture.shells, &fixture.workspace, &[], false, &|_| {}))
                .unwrap_err();
        assert!(
            matches!(&error, EnvironmentError::Refused(message) if message.contains(needle)),
            "{nixpkgs:?}: {error:?}"
        );
        assert_eq!(
            error.to_error_object().code,
            error_code::ENVIRONMENT_REFUSED
        );
    }
    assert!(fixture.calls().is_empty());
    assert!(fixture.generated().is_empty());
}

#[test]
fn the_generated_flake_quotes_each_name_of_a_package() {
    let text = generate(
        PINNED,
        "x86_64-linux",
        &["hello".to_owned(), "python3Packages.requests".to_owned()],
    );
    let expected = format!(
        r#"# Generated by angelia-daemon under ADR 0066 for a repository without Nix.
# The daemon writes this file again before each build.
{{
  inputs.nixpkgs.url = "path:{PINNED}";

  outputs =
    {{ nixpkgs, ... }}:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
    in
    {{
      devShells.x86_64-linux.default = pkgs.mkShell {{
        packages = [
          pkgs."hello"
          pkgs."python3Packages"."requests"
        ];
      }};
    }};
}}
"#
    );
    assert_eq!(text, expected);
}
