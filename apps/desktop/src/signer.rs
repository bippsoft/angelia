// Signing through the local `gpg` under ADR 0021 and ADR 0082. The page
// hands over the payload of the request it reviewed, and the app signs those
// bytes with the key that `signing_key` names in `client.json`, or with
// GnuPG's default key when it names none. The page never chooses the key.
// GnuPG's own pinentry takes the PIN, so the app never sees it.
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager as _, State};

/// How long one signature may take, with the PIN and the touch.
const SIGN_TIMEOUT: Duration = Duration::from_secs(120);
/// How long listing the configured key may take.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
/// Where GnuPG is usually installed. An app started from the desktop gets a
/// short `PATH`, so these follow the directories of `PATH`.
const GPG_DIRS: [&str; 6] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/local/MacGPG2/bin",
    "/run/current-system/sw/bin",
    "/nix/var/nix/profiles/default/bin",
    "/usr/bin",
];

/// The key a signature is made with, as the page shows it before signing.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SigningKey {
    /// The fingerprint `signing_key` names, or none for GnuPG's default key.
    pub fingerprint: Option<String>,
    /// The user IDs of that key that are not revoked, expired or invalid.
    pub user_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SignErrorKind {
    /// No signature was attempted, such as without a `gpg` or with a
    /// `client.json` that does not parse. The request stays open.
    Unavailable,
    /// The user stopped the signature in the app. The request stays open.
    Canceled,
    /// `gpg` gave no signature in time, which ends the request.
    Timeout,
    /// `gpg` refused to sign, which ends the request.
    Refused,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SignError {
    pub kind: SignErrorKind,
    pub message: String,
}

impl SignError {
    fn new(kind: SignErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

enum Stop {
    Canceled,
    Timeout,
    Failed(std::io::Error),
}

struct Finished {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: String,
}

pub struct Signer {
    gpg: Option<PathBuf>,
    /// A GnuPG home of its own, which only the tests set.
    home: Option<PathBuf>,
    client_file: Result<PathBuf, String>,
    timeout: Duration,
    running: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Signer {
    pub fn new(app: &AppHandle) -> Self {
        Self {
            gpg: find_gpg(),
            home: None,
            client_file: app
                .path()
                .app_config_dir()
                .map(|dir| dir.join("client.json"))
                .map_err(|error| error.to_string()),
            timeout: SIGN_TIMEOUT,
            running: Mutex::new(HashMap::new()),
        }
    }

    fn running(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn configured_key(&self) -> Result<Option<String>, String> {
        configured_key(self.client_file.as_deref().map_err(Clone::clone)?)
    }

    fn command(&self) -> Result<Command, String> {
        let gpg = self.gpg.as_ref().ok_or(
            "no gpg was found on PATH or where GnuPG is usually installed, so install GnuPG",
        )?;
        let mut command = Command::new(gpg);
        if let Some(home) = &self.home {
            // A test's home must never open a prompt on the desktop.
            command
                .arg("--homedir")
                .arg(home)
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("GPG_TTY");
        }
        command.args(["--batch", "--no-tty"]);
        Ok(command)
    }

    /// The key the next signature uses and its user IDs.
    pub fn key(&self) -> Result<SigningKey, String> {
        let Some(fingerprint) = self.configured_key()? else {
            return Ok(SigningKey {
                fingerprint: None,
                user_ids: Vec::new(),
            });
        };
        let mut command = self.command()?;
        command.args([
            "--with-colons",
            "--fixed-list-mode",
            "--list-secret-keys",
            &fingerprint,
        ]);
        let never = AtomicBool::new(false);
        let finished = run(command, &[], LIST_TIMEOUT, &never).map_err(|stop| match stop {
            Stop::Failed(error) => format!("gpg did not start: {error}"),
            _ => "gpg did not list the key in time".to_owned(),
        })?;
        if !finished.status.success() {
            return Err(format!(
                "gpg holds no secret key {fingerprint}, which signing_key in client.json names"
            ));
        }
        let listing = String::from_utf8_lossy(&finished.stdout);
        Ok(SigningKey {
            fingerprint: Some(fingerprint),
            user_ids: user_ids(&listing),
        })
    }

    /// An armored detached signature over exactly `payload`.
    pub fn sign(&self, nonce: &str, payload: &[u8]) -> Result<String, SignError> {
        let unavailable = |message: String| SignError::new(SignErrorKind::Unavailable, message);
        if !is_nonce(nonce) {
            return Err(unavailable(format!(
                "{nonce} is not a signing request's nonce"
            )));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut running = self.running();
            if running.contains_key(nonce) {
                return Err(unavailable(
                    "a signature for this request is already under way".to_owned(),
                ));
            }
            running.insert(nonce.to_owned(), cancel.clone());
        }
        let result = self.sign_with(payload, &cancel);
        self.running().remove(nonce);
        result
    }

    fn sign_with(&self, payload: &[u8], cancel: &AtomicBool) -> Result<String, SignError> {
        let unavailable = |message: String| SignError::new(SignErrorKind::Unavailable, message);
        let key = self.configured_key().map_err(unavailable)?;
        let mut command = self.command().map_err(unavailable)?;
        command.args([
            "--status-fd",
            "2",
            "--armor",
            "--detach-sign",
            "--output",
            "-",
        ]);
        if let Some(key) = &key {
            command.args(["--local-user", key]);
        }
        let finished = match run(command, payload, self.timeout, cancel) {
            Ok(finished) => finished,
            Err(Stop::Canceled) => {
                return Err(SignError::new(
                    SignErrorKind::Canceled,
                    "the signature was stopped in the app",
                ));
            }
            Err(Stop::Timeout) => {
                return Err(SignError::new(
                    SignErrorKind::Timeout,
                    format!(
                        "gpg gave no signature within {} seconds, so the app stopped it",
                        self.timeout.as_secs()
                    ),
                ));
            }
            Err(Stop::Failed(error)) => {
                return Err(unavailable(format!("gpg did not start: {error}")));
            }
        };
        let signature = String::from_utf8(finished.stdout).unwrap_or_default();
        let created = finished
            .stderr
            .lines()
            .any(|line| line.starts_with("[GNUPG:] SIG_CREATED "));
        if finished.status.success()
            && created
            && signature.starts_with("-----BEGIN PGP SIGNATURE-----")
        {
            return Ok(signature);
        }
        Err(SignError::new(
            SignErrorKind::Refused,
            failure(&finished.stderr, finished.status, key.as_deref()),
        ))
    }

    /// Stops the `gpg` that signs for `nonce`, if one runs.
    pub fn cancel(&self, nonce: &str) {
        if let Some(cancel) = self.running().get(nonce) {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Runs `command` with `input` on its standard input until it exits, the
/// time runs out or `cancel` is set. A stopped `gpg` is killed.
fn run(
    mut command: Command,
    input: &[u8],
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Finished, Stop> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Stop::Failed)?;
    let mut stdin = child.stdin.take();
    let input = input.to_vec();
    let writer = thread::spawn(move || {
        // A `gpg` that exits early closes the pipe, which its status reports.
        if let Some(stdin) = stdin.as_mut() {
            let _ = stdin.write_all(&input);
        }
    });
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(stop(&mut child, Stop::Failed(error))),
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(stop(&mut child, Stop::Canceled));
        }
        if started.elapsed() >= timeout {
            return Err(stop(&mut child, Stop::Timeout));
        }
        thread::sleep(POLL);
    };
    let _ = writer.join();
    let joined = |pipe: Option<thread::JoinHandle<Vec<u8>>>| {
        pipe.and_then(|pipe| pipe.join().ok()).unwrap_or_default()
    };
    Ok(Finished {
        status,
        stdout: joined(stdout),
        stderr: String::from_utf8_lossy(&joined(stderr)).into_owned(),
    })
}

fn drain(mut pipe: impl std::io::Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

fn stop(child: &mut Child, stop: Stop) -> Stop {
    let _ = child.kill();
    let _ = child.wait();
    stop
}

/// Explains why `gpg` made no signature, from its status lines and its last
/// message. The text reaches the daemon, which records it as the reason.
fn failure(stderr: &str, status: ExitStatus, key: Option<&str>) -> String {
    let code = stderr.lines().find_map(|line| {
        let fields = line.strip_prefix("[GNUPG:] FAILURE ")?;
        fields.split(' ').nth(1)?.parse::<u32>().ok()
    });
    let key = key.map_or_else(
        || "GnuPG's default key".to_owned(),
        |key| format!("key {key}"),
    );
    // The code part of a libgpg-error value, which drops the source.
    let cause = match code.map(|code| code & 0xffff) {
        Some(17) => Some(format!("gpg holds no secret key for {key}")),
        Some(54) => Some(format!("gpg cannot sign with {key}")),
        Some(11 | 87) => Some("the PIN or passphrase was wrong".to_owned()),
        Some(99 | 198) => Some("the PIN entry was cancelled".to_owned()),
        Some(130) => Some("the card's PIN is blocked".to_owned()),
        Some(62) => Some("the card or the PIN entry timed out".to_owned()),
        Some(110 | 112) => Some(format!("no card that holds {key} is present")),
        Some(114) => Some("the card did not confirm the signature".to_owned()),
        // No pinentry, a failed pinentry, and a pinentry that needs a
        // terminal, which an app started from the desktop does not have.
        Some(85 | 86 | 32870) => Some(
            "GnuPG could not open a PIN prompt, so set pinentry-program in gpg-agent.conf to a graphical pinentry such as pinentry-mac or pinentry-gnome3".to_owned(),
        ),
        _ => None,
    };
    let said = stderr.lines().rfind(|line| line.starts_with("gpg: "));
    match (cause, said) {
        (Some(cause), Some(said)) => format!("gpg did not sign, since {cause} ({said})"),
        (Some(cause), None) => format!("gpg did not sign, since {cause}"),
        (None, Some(said)) => format!("gpg did not sign ({said})"),
        (None, None) => format!("gpg did not sign and exited with {status}"),
    }
}

/// The fingerprint `signing_key` names in `client.json`, after ADR 0060.
/// A missing file or key means GnuPG's default key.
fn configured_key(file: &Path) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    let settings: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", file.display()))?;
    match &settings["signer"] {
        serde_json::Value::Null => {}
        serde_json::Value::String(signer) if signer == "gpg" => {}
        other => {
            return Err(format!(
                "signer in {} is {other}, and this build signs only with gpg",
                file.display()
            ));
        }
    }
    match &settings["signing_key"] {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(key) => fingerprint(key).map(Some).ok_or_else(|| {
            format!(
                "signing_key in {} is not an OpenPGP fingerprint of 40 or 64 hexadecimal digits",
                file.display()
            )
        }),
        _ => Err(format!("signing_key in {} is not a string", file.display())),
    }
}

/// A fingerprint in upper case, with any spaces removed.
fn fingerprint(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(|c| *c != ' ').collect();
    let valid = matches!(digits.len(), 40 | 64) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| digits.to_ascii_uppercase())
}

fn is_nonce(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The user IDs of the first key of a `--with-colons` listing, without
/// those that are revoked, expired or invalid.
fn user_ids(listing: &str) -> Vec<String> {
    let mut keys = 0;
    let mut ids = Vec::new();
    for line in listing.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        match fields.first() {
            Some(&"sec" | &"pub") => keys += 1,
            Some(&"uid") if keys == 1 => {
                let validity = fields.get(1).copied().unwrap_or_default();
                if !matches!(validity, "r" | "e" | "i")
                    && let Some(id) = fields.get(9)
                {
                    ids.push(unescape(id));
                }
            }
            _ => {}
        }
    }
    ids
}

/// Undoes the `\xHH` escapes of a `--with-colons` field.
fn unescape(field: &str) -> String {
    let mut bytes = Vec::with_capacity(field.len());
    let raw = field.as_bytes();
    let mut at = 0;
    while at < raw.len() {
        let escaped = raw.get(at..at + 4).and_then(|chunk| {
            let hex = chunk.strip_prefix(b"\\x")?;
            u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
        });
        match escaped {
            Some(byte) => {
                bytes.push(byte);
                at += 4;
            }
            None => {
                bytes.push(raw[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `gpg` on `PATH`, or else in a directory where GnuPG is usually installed.
fn find_gpg() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".nix-profile/bin"));
    }
    if let Some(user) = std::env::var_os("USER") {
        let mut profile = OsString::from("/etc/profiles/per-user/");
        profile.push(user);
        dirs.push(PathBuf::from(profile).join("bin"));
    }
    dirs.extend(GPG_DIRS.iter().map(PathBuf::from));
    dirs.into_iter()
        .map(|dir| dir.join("gpg"))
        .find(|gpg| gpg.is_file())
}

/// The key the next signature uses, so the page can show it.
#[tauri::command]
pub async fn gpg_key(signer: State<'_, Arc<Signer>>) -> Result<SigningKey, String> {
    let signer = signer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || signer.key())
        .await
        .map_err(|error| error.to_string())?
}

/// Signs the payload of the request `nonce` names.
#[tauri::command]
pub async fn gpg_sign(
    signer: State<'_, Arc<Signer>>,
    nonce: String,
    payload: String,
) -> Result<String, SignError> {
    let signer = signer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || signer.sign(&nonce, payload.as_bytes()))
        .await
        .map_err(|error| SignError::new(SignErrorKind::Unavailable, error.to_string()))?
}

/// Stops the signature for `nonce`, which leaves the request open.
#[tauri::command]
pub fn gpg_cancel(signer: State<'_, Arc<Signer>>, nonce: String) {
    signer.cancel(&nonce);
}

#[cfg(test)]
mod tests;
