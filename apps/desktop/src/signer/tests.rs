//! Signatures from the `gpg` on `PATH`, each with a key made for the test in
//! a GnuPG home of its own. A prompt that never answers is `cat`, which waits
//! for the agent as the agent waits for it.

use std::os::unix::fs::DirBuilderExt as _;
use std::sync::atomic::AtomicUsize;

use super::*;

const NONCE: &str = "0123456789abcdef0123456789abcdef";
/// A payload with a byte outside ASCII, so the bytes signed are checked.
const PAYLOAD: &str = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\
    parent aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n\
    author Ada Lovelace <ada@example.org> 1767000000 +0100\n\
    committer Ada Lovelace <ada@example.org> 1767000000 +0100\n\n\
    Add search, café.\n";

/// A GnuPG home with one Ed25519 key, whose agent stops on drop.
struct Home {
    dir: PathBuf,
    fingerprint: String,
}

impl Home {
    /// The home sits under `/tmp` when the temporary directory has a long
    /// path, since the agent's socket path has to fit in about 100 bytes.
    fn new(passphrase: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let temp = std::env::temp_dir();
        let base = if temp.as_os_str().len() > 40 && Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            temp
        };
        let dir = base.join(format!(
            "adgpg-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let mut home = Self {
            dir,
            fingerprint: String::new(),
        };
        home.gpg(
            passphrase,
            &[
                "--quick-gen-key",
                "Ada Lovelace <ada@example.org>",
                "ed25519",
                "sign",
                "never",
            ],
        );
        let listed = home.gpg("", &["--with-colons", "--list-secret-keys"]);
        home.fingerprint = listed
            .lines()
            .find_map(|line| line.strip_prefix("fpr:"))
            .and_then(|fields| fields.split(':').nth(8))
            .unwrap()
            .to_owned();
        // The agent caches the passphrase of a new key, so it starts again.
        home.kill_agent();
        home
    }

    fn gpg(&self, passphrase: &str, args: &[&str]) -> String {
        let output = Command::new("gpg")
            .arg("--homedir")
            .arg(&self.dir)
            .args([
                "--batch",
                "--pinentry-mode",
                "loopback",
                "--passphrase",
                passphrase,
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "gpg {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn kill_agent(&self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(&self.dir)
            .args(["--kill", "all"])
            .output();
    }

    /// Makes the agent start `program` as its pinentry.
    fn pinentry(&self, program: &Path) {
        std::fs::write(
            self.dir.join("gpg-agent.conf"),
            format!("pinentry-program {}\n", program.display()),
        )
        .unwrap();
    }

    /// A signer for this home with `client.json` holding `settings`.
    fn signer(&self, settings: &str, timeout: Duration) -> Signer {
        let client_file = self.dir.join("client.json");
        std::fs::write(&client_file, settings).unwrap();
        Signer {
            gpg: find_gpg(),
            home: Some(self.dir.clone()),
            client_file: Ok(client_file),
            timeout,
            running: Mutex::new(HashMap::new()),
        }
    }

    fn keyed(&self, timeout: Duration) -> Signer {
        self.signer(
            &format!(r#"{{"signing_key":"{}"}}"#, self.fingerprint),
            timeout,
        )
    }

    /// The `[GNUPG:]` lines of `gpg --verify` for `signature` over `payload`.
    fn verify(&self, signature: &str, payload: &[u8]) -> String {
        let signed = self.dir.join("payload");
        let detached = self.dir.join("payload.asc");
        std::fs::write(&signed, payload).unwrap();
        std::fs::write(&detached, signature).unwrap();
        let output = Command::new("gpg")
            .arg("--homedir")
            .arg(&self.dir)
            .args(["--batch", "--status-fd", "1", "--verify"])
            .args([&detached, &signed])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.kill_agent();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn program(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no {name} on PATH"))
}

#[test]
fn the_configured_key_signs_the_exact_payload_bytes() {
    let home = Home::new("");
    let signer = home.keyed(SIGN_TIMEOUT);
    let signature = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap();
    assert!(signature.starts_with("-----BEGIN PGP SIGNATURE-----"));

    let verified = home.verify(&signature, PAYLOAD.as_bytes());
    assert!(verified.contains("[GNUPG:] GOODSIG "), "{verified}");
    assert!(verified.contains(&home.fingerprint), "{verified}");
    // The same signature over other bytes does not verify.
    let other = PAYLOAD.replace("café", "cafe");
    assert!(
        home.verify(&signature, other.as_bytes())
            .contains("[GNUPG:] BADSIG ")
    );
    assert!(signer.running().is_empty());
}

#[test]
fn without_a_configured_key_gpg_signs_with_its_default_key() {
    let home = Home::new("");
    let signer = home.signer("{}", SIGN_TIMEOUT);
    assert_eq!(
        signer.key().unwrap(),
        SigningKey {
            fingerprint: None,
            user_ids: Vec::new()
        }
    );
    let signature = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap();
    assert!(
        home.verify(&signature, PAYLOAD.as_bytes())
            .contains(&home.fingerprint)
    );
}

#[test]
fn the_key_lists_its_user_ids_without_revoked_ones() {
    let home = Home::new("");
    home.gpg(
        "",
        &[
            "--quick-add-uid",
            &home.fingerprint,
            "Ada <ada@work.example>",
        ],
    );
    home.gpg(
        "",
        &[
            "--quick-add-uid",
            &home.fingerprint,
            "Old <ada@old.example>",
        ],
    );
    home.gpg(
        "",
        &[
            "--quick-revoke-uid",
            &home.fingerprint,
            "Old <ada@old.example>",
        ],
    );
    let spaced: String = home
        .fingerprint
        .to_ascii_lowercase()
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    let signer = home.signer(
        &format!(r#"{{"signer":"gpg","signing_key":"{spaced}"}}"#),
        SIGN_TIMEOUT,
    );
    let mut key = signer.key().unwrap();
    assert_eq!(key.fingerprint.as_deref(), Some(home.fingerprint.as_str()));
    // gpg lists the primary user ID, which the last one added became, first.
    key.user_ids.sort();
    assert_eq!(
        key.user_ids,
        ["Ada <ada@work.example>", "Ada Lovelace <ada@example.org>"]
    );
}

#[test]
fn a_key_gpg_does_not_hold_is_refused() {
    let home = Home::new("");
    let other = "0123456789ABCDEF0123456789ABCDEF01234567";
    let signer = home.signer(&format!(r#"{{"signing_key":"{other}"}}"#), SIGN_TIMEOUT);
    let error = signer.key().unwrap_err();
    assert!(error.contains("no secret key"), "{error}");
    let error = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap_err();
    assert_eq!(error.kind, SignErrorKind::Refused);
    assert!(
        error
            .message
            .contains(&format!("no secret key for key {other}")),
        "{}",
        error.message
    );
}

#[test]
fn a_prompt_that_never_answers_times_out() {
    let home = Home::new("passphrase");
    home.pinentry(&program("cat"));
    let signer = home.keyed(Duration::from_secs(5));
    let error = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap_err();
    assert_eq!(error.kind, SignErrorKind::Timeout, "{}", error.message);
    assert!(error.message.contains("within 5 seconds"));
    assert!(signer.running().is_empty());
}

#[test]
fn a_cancel_stops_gpg_and_a_second_signature_waits_for_it() {
    let home = Home::new("passphrase");
    home.pinentry(&program("cat"));
    let signer = Arc::new(home.keyed(SIGN_TIMEOUT));
    let signing = {
        let signer = signer.clone();
        thread::spawn(move || signer.sign(NONCE, PAYLOAD.as_bytes()))
    };
    while signer.running().is_empty() {
        thread::sleep(POLL);
    }
    let twice = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap_err();
    assert_eq!(twice.kind, SignErrorKind::Unavailable);
    signer.cancel(NONCE);
    let error = signing.join().unwrap().unwrap_err();
    assert_eq!(error.kind, SignErrorKind::Canceled);
    assert!(signer.running().is_empty());
}

#[test]
fn a_missing_pinentry_is_refused_with_what_to_set() {
    let home = Home::new("passphrase");
    home.pinentry(&home.dir.join("no-pinentry"));
    let signer = home.keyed(SIGN_TIMEOUT);
    let error = signer.sign(NONCE, PAYLOAD.as_bytes()).unwrap_err();
    assert_eq!(error.kind, SignErrorKind::Refused);
    assert!(
        error.message.contains("set pinentry-program"),
        "{}",
        error.message
    );
}

#[test]
fn client_json_names_the_key() {
    let dir = std::env::temp_dir().join(format!("adgpg-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("client.json");
    let key = "1897ed065ea6a0f5846dc5a5a6983054003a60d8";
    let read = |text: &str| {
        std::fs::write(&file, text).unwrap();
        configured_key(&file)
    };
    assert_eq!(configured_key(&dir.join("missing.json")), Ok(None));
    assert_eq!(read(r#"{"inspector":"shown"}"#), Ok(None));
    assert_eq!(read(r#"{"signing_key":null}"#), Ok(None));
    assert_eq!(
        read(&format!(r#"{{"signer":"gpg","signing_key":"{key}"}}"#)),
        Ok(Some(key.to_ascii_uppercase()))
    );
    for refused in [
        r#"{"signing_key":"1897ED06"}"#,
        r#"{"signing_key":"Ada Lovelace"}"#,
        r#"{"signing_key":42}"#,
        r#"{"signer":"pcsc"}"#,
        "not json",
    ] {
        assert!(read(refused).is_err(), "{refused} was accepted");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_fingerprint_has_forty_or_sixty_four_hexadecimal_digits() {
    assert_eq!(fingerprint(&"a".repeat(40)), Some("A".repeat(40)));
    assert_eq!(fingerprint(&"b".repeat(64)), Some("B".repeat(64)));
    assert_eq!(fingerprint(&"c".repeat(39)), None);
    assert_eq!(fingerprint(&format!("{}g", "c".repeat(39))), None);
    assert!(is_nonce(NONCE));
    assert!(!is_nonce(&NONCE.to_ascii_uppercase()));
    assert!(!is_nonce("0123"));
}

#[test]
fn a_failure_names_the_cause_and_what_gpg_said() {
    let exited = || Command::new(program("false")).status().unwrap();
    let cancelled = "[GNUPG:] KEY_CONSIDERED ABC 2\n[GNUPG:] BEGIN_SIGNING H10\n\
        gpg: signing failed: Operation cancelled\n[GNUPG:] FAILURE sign 83886179\n\
        gpg: signing failed: Operation cancelled\n";
    assert_eq!(
        failure(cancelled, exited(), None),
        "gpg did not sign, since the PIN entry was cancelled (gpg: signing failed: Operation cancelled)"
    );
    let terminal = "gpg: signing failed: Inappropriate ioctl for device\n\
        [GNUPG:] FAILURE sign 83918950\n";
    assert!(failure(terminal, exited(), None).contains("graphical pinentry"));
    let card = "[GNUPG:] FAILURE sign 100663408\ngpg: signing failed: Card not present\n";
    assert!(failure(card, exited(), Some("ABC")).contains("no card that holds key ABC"));
    let unknown = "[GNUPG:] FAILURE sign 1\ngpg: signing failed: General error\n";
    assert_eq!(
        failure(unknown, exited(), None),
        "gpg did not sign (gpg: signing failed: General error)"
    );
    assert!(failure("", exited(), None).starts_with("gpg did not sign and exited with"));
}

#[test]
fn colon_escapes_are_undone_in_user_ids() {
    let listing = "sec:u:255:22:A:1:::u:::scSC:::+::ed25519:::0:\n\
        fpr:::::::::ABC:\n\
        uid:u::::1::H::Ada \\x3a Lovelace <ada@example.org>::::::::::0:\n\
        uid:e::::1::H::Expired <old@example.org>::::::::::0:\n\
        sec:u:255:22:B:1:::u:::scSC:::+::ed25519:::0:\n\
        uid:u::::1::H::Other <other@example.org>::::::::::0:\n";
    assert_eq!(user_ids(listing), ["Ada : Lovelace <ada@example.org>"]);
}
