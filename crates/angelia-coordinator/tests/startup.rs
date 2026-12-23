//! Runs the `angelia-coordinator` binary against a fresh state directory.
//!
//! The coordinator serves until a signal, so each start listens on a free
//! loopback port, logs JSON, and is stopped with SIGTERM once a test is done.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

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

/// Runs the binary with `args`, `envs` and `stdin`, and returns its output.
fn run_with(args: &[&str], envs: &[(&str, &str)], stdin: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_angelia-coordinator"))
        .args(args)
        .env_clear()
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// A coordinator process serving on a free loopback port.
struct Serving {
    child: Child,
    address: String,
    lines: mpsc::Receiver<String>,
    log: String,
}

impl Serving {
    /// Starts the binary and waits until it listens. Everything it logged
    /// before listening, such as the bootstrap token, is then in [`Self::log`].
    fn start(args: &[&str], envs: &[(&str, &str)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_angelia-coordinator"))
            .args(args)
            .env_clear()
            .envs(envs.iter().copied())
            .env("ANGELIA_COORDINATOR_LISTEN_ADDRESS", "127.0.0.1:0")
            .env("ANGELIA_COORDINATOR_LOG__FORMAT", "json")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut log = String::new();
        loop {
            let Ok(line) = lines.recv_timeout(Duration::from_secs(60)) else {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the coordinator did not start listening:\n{log}");
            };
            log.push_str(&line);
            log.push('\n');
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line)
                && event["fields"]["message"] == "listening"
                && let Some(address) = event["fields"]["address"].as_str()
            {
                return Self {
                    child,
                    address: address.to_owned(),
                    lines,
                    log,
                };
            }
        }
    }

    fn log(&self) -> &str {
        &self.log
    }

    /// Sends one HTTP/1.1 request and returns the whole answer.
    fn get(&self, path: &str) -> String {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n\r\n",
            self.address
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    /// Stops the coordinator with SIGTERM and returns its status and whole log.
    fn stop(mut self) -> (ExitStatus, String) {
        let killed = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        let status = self.child.wait().unwrap();
        // The reader ends at the end of stderr, which closes the channel.
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(30)) {
            self.log.push_str(&line);
            self.log.push('\n');
        }
        (status, self.log)
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The generated bootstrap tokens in a log, each `agb_` and 43 base64url characters.
fn generated_tokens(log: &str) -> Vec<String> {
    log.match_indices("agb_")
        .map(|(start, _)| {
            log[start..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|token| token.len() == 4 + 43)
        .collect()
}

const PASSWORD: &str = "correct horse battery staple";

#[test]
fn start_creates_the_sqlite_database_and_migrates_it() {
    let dir = TempDir::new("startup");
    let state_dir = dir.0.join("state");
    let config = dir.0.join("coordinator.toml");
    std::fs::write(&config, format!("stateDir = \"{}\"\n", state_dir.display())).unwrap();

    // The second start finds the database and its migrations already in place.
    for _ in 0..2 {
        let serving = Serving::start(&["--config", config.to_str().unwrap()], &[]);
        let status = serving.get("/api/v1/status");
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert!(status.contains(r#""owner_exists":false"#), "{status}");
        let (exit, log) = serving.stop();
        assert!(exit.success(), "{log}");
        assert!(log.contains("received a signal to stop"), "{log}");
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
fn unreachable_postgres_fails_start_and_names_the_database() {
    let dir = TempDir::new("postgres");
    let config = dir.0.join("coordinator.toml");
    // A socket directory that does not exist fails at once, with no retry.
    let socket = dir.0.join("no-such-socket-directory");
    std::fs::write(
        &config,
        format!(
            "stateDir = \"{}\"\n[database]\nurl = \"postgres://angelia@localhost/angelia?host={}\"\n",
            dir.0.display(),
            socket.display()
        ),
    )
    .unwrap();

    let output = run(&config);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr
            .contains("cannot open the Postgres database at postgres://angelia@localhost/angelia"),
        "{stderr}"
    );
    assert!(!dir.0.join("coordinator.db").exists());
}

#[test]
fn generated_token_is_logged_once_and_sets_the_password_once() {
    let dir = TempDir::new("generated-token");
    let config = dir.0.join("coordinator.toml");
    std::fs::write(
        &config,
        format!("stateDir = \"{}\"\n", dir.0.join("state").display()),
    )
    .unwrap();
    let password = dir.0.join("password");
    std::fs::write(&password, format!("{PASSWORD}\n")).unwrap();
    let config = config.to_str().unwrap();
    let password = password.to_str().unwrap();

    let (exit, log) = Serving::start(&["--config", config], &[]).stop();
    assert!(exit.success(), "{log}");
    let tokens = generated_tokens(&log);
    assert_eq!(tokens.len(), 1, "{log}");
    assert!(log.contains("no owner account exists"), "{log}");

    let bootstrap = [
        "--config",
        config,
        "owner",
        "bootstrap",
        "--token-file",
        "-",
        "--password-file",
        password,
    ];
    let first = run_with(&bootstrap, &[], &format!("{}\n", tokens[0]));
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert!(
        text(&first.stdout).contains("Created the owner account `owner`"),
        "{}",
        text(&first.stdout)
    );

    let second = run_with(&bootstrap, &[], &format!("{}\n", tokens[0]));
    assert!(!second.status.success());
    assert!(
        text(&second.stderr).contains("the owner account already exists"),
        "{}",
        text(&second.stderr)
    );

    // Once the owner exists, a start issues no token.
    let (exit, log) = Serving::start(&["--config", config], &[]).stop();
    assert!(exit.success(), "{log}");
    assert!(generated_tokens(&log).is_empty(), "{log}");
    assert!(log.contains("the owner account exists"), "{log}");
}

#[test]
fn configured_token_is_never_logged_and_sets_the_password_once() {
    let dir = TempDir::new("configured-token");
    let token = "angelia-startup-test-bootstrap-token-0123456789";
    let token_file = dir.0.join("bootstrap-token");
    std::fs::write(&token_file, format!("{token}\n")).unwrap();
    let state_dir = dir.0.join("state");
    let envs = [
        ("ANGELIA_COORDINATOR_STATE_DIR", state_dir.to_str().unwrap()),
        (
            "ANGELIA_COORDINATOR_BOOTSTRAP_TOKEN_FILE",
            token_file.to_str().unwrap(),
        ),
    ];

    let (exit, log) = Serving::start(&[], &envs).stop();
    assert!(exit.success(), "{log}");
    assert!(!log.contains(token), "{log}");
    assert!(generated_tokens(&log).is_empty(), "{log}");
    assert!(log.contains("with the configured bootstrap token"), "{log}");

    let bootstrap = ["owner", "bootstrap", "--password-file", "-"];
    let first = run_with(&bootstrap, &envs, &format!("{PASSWORD}\n"));
    assert!(first.status.success(), "{}", text(&first.stderr));
    let second = run_with(&bootstrap, &envs, &format!("{PASSWORD}\n"));
    assert!(!second.status.success());
    assert!(
        text(&second.stderr).contains("the owner account already exists"),
        "{}",
        text(&second.stderr)
    );

    for output in [&first, &second] {
        assert!(!text(&output.stdout).contains(token));
        assert!(!text(&output.stderr).contains(token));
        assert!(!text(&output.stderr).contains(PASSWORD));
    }
}

#[test]
fn wrong_token_is_refused_and_leaves_the_bootstrap_pending() {
    let dir = TempDir::new("wrong-token");
    let state_dir = dir.0.join("state");
    let envs = [("ANGELIA_COORDINATOR_STATE_DIR", state_dir.to_str().unwrap())];

    let (_, log) = Serving::start(&[], &envs).stop();
    let tokens = generated_tokens(&log);
    assert_eq!(tokens.len(), 1);
    let password = dir.0.join("password");
    std::fs::write(&password, PASSWORD).unwrap();
    let bootstrap = [
        "owner",
        "bootstrap",
        "--token-file",
        "-",
        "--password-file",
        password.to_str().unwrap(),
    ];

    let wrong = run_with(&bootstrap, &envs, "agb_not-the-token\n");
    assert!(!wrong.status.success());
    assert!(
        text(&wrong.stderr).contains("not the pending one"),
        "{}",
        text(&wrong.stderr)
    );

    // Both secrets can come on standard input, the token on the first line.
    let right = run_with(
        &[
            "owner",
            "bootstrap",
            "--token-file",
            "-",
            "--password-file",
            "-",
        ],
        &envs,
        &format!("{}\n{PASSWORD}\n", tokens[0]),
    );
    assert!(right.status.success(), "{}", text(&right.stderr));
}

#[test]
fn the_owner_bootstraps_while_the_coordinator_serves() {
    let dir = TempDir::new("bootstrap-while-serving");
    let state_dir = dir.0.join("state");
    let envs = [("ANGELIA_COORDINATOR_STATE_DIR", state_dir.to_str().unwrap())];
    let serving = Serving::start(&[], &envs);
    let tokens = generated_tokens(serving.log());
    assert_eq!(tokens.len(), 1, "{}", serving.log());

    let bootstrap = [
        "owner",
        "bootstrap",
        "--token-file",
        "-",
        "--password-file",
        "-",
    ];
    let created = run_with(&bootstrap, &envs, &format!("{}\n{PASSWORD}\n", tokens[0]));
    assert!(created.status.success(), "{}", text(&created.stderr));
    let status = serving.get("/api/v1/status");
    assert!(status.contains(r#""owner_exists":true"#), "{status}");

    let (exit, log) = serving.stop();
    assert!(exit.success(), "{log}");
}
