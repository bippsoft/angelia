//! Runs the `angelia-coordinator` binary against a fresh state directory.

use std::path::PathBuf;
use std::process::Command;

use angelia_coordinator::storage::{SqliteStorage, Storage as _};

/// A directory under the system temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("angelia-coordinator-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(config: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_angelia-coordinator"))
        .arg("--config")
        .arg(config)
        .env_clear()
        .output()
        .unwrap()
}

#[test]
fn start_creates_the_sqlite_database_and_migrates_it() {
    let dir = TempDir::new("startup");
    let state_dir = dir.0.join("state");
    let config = dir.0.join("coordinator.toml");
    std::fs::write(&config, format!("stateDir = \"{}\"\n", state_dir.display())).unwrap();

    // The second start finds the database and its migrations already in place.
    for _ in 0..2 {
        let output = run(&config);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let database = state_dir.join("coordinator.db");
    assert!(database.is_file());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let storage = SqliteStorage::open(&database).await.unwrap();
        assert_eq!(storage.users().await.unwrap(), Vec::new());
        storage.close().await;
    });
}

#[test]
fn postgres_is_refused_until_its_backend_exists() {
    let dir = TempDir::new("postgres");
    let config = dir.0.join("coordinator.toml");
    std::fs::write(
        &config,
        format!(
            "stateDir = \"{}\"\n[database]\nurl = \"postgres://angelia@localhost/angelia\"\n",
            dir.0.display()
        ),
    )
    .unwrap();

    let output = run(&config);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no Postgres backend"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
