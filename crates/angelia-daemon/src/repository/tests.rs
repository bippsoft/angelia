//! Registration against temporary repositories made with the `jj` and `git`
//! on `PATH`, which the devShell and the nextest check take from
//! `daemon-tools`.

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;

use super::*;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "angelia-repository-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        // macOS reaches the temporary directory through a symbolic link.
        Self(std::fs::canonicalize(path).unwrap())
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Creates `name` and runs `program` with `args` in it.
    pub fn repository(&self, name: &str, program: &str, args: &[&str]) -> PathBuf {
        let dir = self.dir(name);
        let output = Command::new(program)
            .args(args)
            .current_dir(&dir)
            .env("HOME", &self.0)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        dir
    }

    /// A script named `name` that prints `version`.
    fn fake_tool(&self, name: &str, version: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho '{version}'\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path(dir: &Path) -> &str {
    dir.to_str().unwrap()
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn versions_compare_by_major_and_minor() {
    assert_eq!(parse_version("0.48.0"), Some((0, 48)));
    assert_eq!(parse_version("2.39.5"), Some((2, 39)));
    assert_eq!(parse_version("0.47.0-1a2b3c"), Some((0, 47)));
    assert_eq!(parse_version("2.42"), Some((2, 42)));
    assert_eq!(parse_version("next"), None);
    assert!(parse_version("0.47.1").unwrap() >= JJ_FLOOR);
    assert!(parse_version("0.46.9").unwrap() < JJ_FLOOR);
    assert!(parse_version("2.41.0").unwrap() < GIT_FLOOR);
}

#[test]
fn colocated_jj_and_plain_git_register_and_persist() {
    let temp = TempDir::new();
    let jj = temp.repository("app", "jj", &["git", "init", "--colocate"]);
    let git = temp.repository("lib", "git", &["init", "-q"]);
    let state = temp.0.join("state");
    let registry = Registry::load(&state, Tools::default()).unwrap();
    assert!(registry.list().is_empty());

    let app = block_on(registry.register(path(&jj), None)).unwrap();
    assert_eq!((app.path.as_str(), app.vcs), (path(&jj), Vcs::Jj));
    assert!(app.id.as_str().starts_with("re-"), "{}", app.id);
    let lib = block_on(registry.register(&format!("{}/", path(&git)), None)).unwrap();
    assert_eq!((lib.path.as_str(), lib.vcs), (path(&git), Vcs::Git));

    // A second registration keeps the id.
    assert_eq!(block_on(registry.register(path(&jj), None)).unwrap(), app);

    let mode = std::fs::metadata(state.join(FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let reloaded = Registry::load(&state, Tools::default()).unwrap();
    assert_eq!(reloaded.list(), vec![app, lib]);
}

#[test]
fn a_registration_names_a_devshell_and_the_next_one_replaces_it() {
    let temp = TempDir::new();
    let git = temp.repository("lib", "git", &["init", "-q"]);
    let registry = Registry::load(&temp.0.join("state"), Tools::default()).unwrap();
    let named = block_on(registry.register(path(&git), Some("ci"))).unwrap();
    assert_eq!(named.shell.as_deref(), Some("ci"));
    let plain = block_on(registry.register(path(&git), None)).unwrap();
    assert_eq!((plain.id, plain.shell), (named.id, None));

    for shell in ["", "1st", "ci.x86", "a b", "${x}"] {
        let error = block_on(registry.register(path(&git), Some(shell))).unwrap_err();
        assert!(
            matches!(&error, RegisterError::Shell(_)),
            "{shell}: {error:?}"
        );
        assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
    }
    for shell in ["_x", "ci-py3", "rust'"] {
        assert!(check_shell(shell).is_ok(), "{shell}");
    }
}

#[test]
fn a_registration_lists_fallback_packages_and_the_next_one_replaces_them() {
    let temp = TempDir::new();
    let git = temp.repository("lib", "git", &["init", "-q"]);
    let state = temp.0.join("state");
    let registry = Registry::load(&state, Tools::default()).unwrap();
    let packages = vec!["python3".to_owned(), "python3Packages.requests".to_owned()];
    let listed = block_on(registry.register_with(path(&git), None, &packages)).unwrap();
    assert_eq!(listed.packages, packages);
    let reloaded = Registry::load(&state, Tools::default()).unwrap();
    assert_eq!(reloaded.list(), vec![listed.clone()]);
    let plain = block_on(registry.register(path(&git), None)).unwrap();
    assert_eq!((plain.id, plain.packages), (listed.id, Vec::new()));

    for package in ["", "a..b", ".a", "a.", "a b", "a\"b", "${x}", "a\\b"] {
        let packages = [package.to_owned()];
        let error = block_on(registry.register_with(path(&git), None, &packages)).unwrap_err();
        assert!(
            matches!(&error, RegisterError::Package(_)),
            "{package}: {error:?}"
        );
        assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
    }
    for package in ["hello", "gtk+3", "7zz", "python3Packages.requests", "rust'"] {
        assert!(check_package(package).is_ok(), "{package}");
    }
}

#[test]
fn a_jj_repository_without_colocation_is_refused_with_the_command() {
    let temp = TempDir::new();
    let dir = temp.repository("app", "jj", &["git", "init", "--no-colocate"]);
    let error = block_on(Tools::default().detect(path(&dir))).unwrap_err();
    let command = format!("jj -R {} git colocation enable", path(&dir));
    assert!(
        matches!(&error, RegisterError::NotColocated { command: c, .. } if *c == command),
        "{error:?}"
    );
    let object = error.to_error_object();
    assert_eq!(object.code, error_code::REPOSITORY_REFUSED);
    assert!(object.message.contains(&command), "{}", object.message);
    assert_eq!(object.data, Some(serde_json::json!({ "command": command })));

    // The command it names makes the repository register.
    let output = Command::new("sh")
        .args(["-c", &command])
        .env("HOME", &temp.0)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let (_, vcs) = block_on(Tools::default().detect(path(&dir))).unwrap();
    assert_eq!(vcs, Vcs::Jj);
}

#[test]
fn paths_that_are_not_a_repository_root_are_refused() {
    let temp = TempDir::new();
    let git = temp.repository("lib", "git", &["init", "-q"]);
    let inner = temp.dir("lib/src");
    let empty = temp.dir("empty");
    let tools = Tools::default();

    let error = block_on(tools.detect(path(&inner))).unwrap_err();
    assert!(
        matches!(&error, RegisterError::NotRoot { root, .. } if *root == git),
        "{error:?}"
    );
    let error = block_on(tools.detect(path(&empty))).unwrap_err();
    assert!(
        matches!(error, RegisterError::NotARepository(_)),
        "{error:?}"
    );
    let error = block_on(tools.detect(&format!("{}/missing", path(&temp.0)))).unwrap_err();
    assert!(
        matches!(error, RegisterError::Unreadable { .. }),
        "{error:?}"
    );
    assert_eq!(error.to_error_object().code, error_code::REPOSITORY_REFUSED);

    let error = block_on(tools.detect("lib")).unwrap_err();
    assert!(matches!(error, RegisterError::Relative(_)), "{error:?}");
    assert_eq!(error.to_error_object().code, error_code::INVALID_PARAMS);
}

#[test]
fn tools_older_than_the_floors_are_refused() {
    let temp = TempDir::new();
    let jj = temp.repository("app", "jj", &["git", "init", "--colocate"]);
    let git = temp.repository("lib", "git", &["init", "-q"]);

    let old_jj = Tools {
        jj: temp.fake_tool("old-jj", "jj 0.46.0"),
        git: PathBuf::from("git"),
        ..Tools::default()
    };
    // A git repository needs no jj.
    assert_eq!(block_on(old_jj.detect(path(&git))).unwrap().1, Vcs::Git);
    let error = block_on(old_jj.detect(path(&jj))).unwrap_err();
    assert_eq!(
        error.to_string(),
        "jj 0.46.0 is older than 0.47, the oldest this daemon accepts"
    );

    let old_git = Tools {
        jj: PathBuf::from("jj"),
        git: temp.fake_tool("old-git", "git version 2.39.5 (Apple Git-154)"),
        ..Tools::default()
    };
    let error = block_on(old_git.detect(path(&git))).unwrap_err();
    assert_eq!(
        error.to_string(),
        "git 2.39.5 is older than 2.42, the oldest this daemon accepts"
    );

    let missing = Tools {
        jj: temp.0.join("no-such-jj"),
        git: PathBuf::from("git"),
        ..Tools::default()
    };
    let error = block_on(missing.detect(path(&jj))).unwrap_err();
    assert!(
        matches!(error, RegisterError::Tool { tool: "jj", .. }),
        "{error:?}"
    );
}

#[test]
fn shell_quoting_keeps_plain_paths_and_quotes_the_rest() {
    assert_eq!(shell_quote("/srv/app-1"), "/srv/app-1");
    assert_eq!(shell_quote("/srv/my app"), "'/srv/my app'");
    assert_eq!(shell_quote("/srv/it's"), r"'/srv/it'\''s'");
}
