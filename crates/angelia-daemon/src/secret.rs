//! The one loader every daemon secret goes through, as ADR 0012 requires.
//!
//! A secret is read from the systemd credential of its name in
//! `$CREDENTIALS_DIRECTORY`, or else from the file its `--*-file` option or
//! environment variable names. A secret is never an option value.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use secrecy::SecretString;

/// A secret the daemon reads, named once for its credential and its option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretSpec {
    /// What the secret is, for messages.
    pub what: &'static str,
    /// Credential name in `$CREDENTIALS_DIRECTORY`.
    pub credential: &'static str,
    /// The option naming the file that holds the secret.
    pub file_option: &'static str,
}

/// Why a secret could not be read. None of the variants carries the secret.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("no {} found. Pass the systemd credential `{}` or {}", .0.what, .0.credential, .0.file_option)]
    Missing(SecretSpec),

    #[error("`{}` must be an absolute path outside /nix/store", .0.file_option)]
    Path(SecretSpec),

    #[error("cannot read the {what} from {}: {source}", path.display())]
    Read {
        what: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("the {what} in {} is empty or not UTF-8", path.display())]
    Empty { what: &'static str, path: PathBuf },
}

/// Reads `spec` from its credential in `credentials_dir`, which wins, or
/// else from `file`. Surrounding whitespace is dropped.
pub fn read(
    spec: SecretSpec,
    credentials_dir: Option<&Path>,
    file: Option<&Path>,
) -> Result<SecretString, SecretError> {
    let credential = credentials_dir
        .map(|dir| dir.join(spec.credential))
        .filter(|path| path.exists());
    let path = match (credential, file) {
        (Some(path), _) => path,
        (None, Some(path)) if path.is_absolute() && !path.starts_with("/nix/store") => {
            path.to_owned()
        }
        (None, Some(_)) => return Err(SecretError::Path(spec)),
        (None, None) => return Err(SecretError::Missing(spec)),
    };
    let bytes = fs::read(&path).map_err(|source| SecretError::Read {
        what: spec.what,
        path: path.clone(),
        source,
    })?;
    match String::from_utf8(bytes) {
        Ok(text) if !text.trim().is_empty() => Ok(SecretString::from(text.trim().to_owned())),
        _ => Err(SecretError::Empty {
            what: spec.what,
            path,
        }),
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;

    use super::*;

    const SPEC: SecretSpec = SecretSpec {
        what: "test token",
        credential: "testToken",
        file_option: "--test-token-file",
    };

    #[test]
    fn the_credential_wins_over_the_file() {
        let dir = std::env::temp_dir().join(format!("angelia-secret-{}", std::process::id()));
        let credentials = dir.join("credentials");
        fs::create_dir_all(&credentials).unwrap();
        let file = dir.join("file");
        fs::write(&file, "from_file\n").unwrap();

        let from_file = read(SPEC, Some(&credentials), Some(&file)).unwrap();
        assert_eq!(from_file.expose_secret(), "from_file");

        fs::write(credentials.join(SPEC.credential), "from_credential").unwrap();
        let from_credential = read(SPEC, Some(&credentials), Some(&file)).unwrap();
        assert_eq!(from_credential.expose_secret(), "from_credential");

        let empty = dir.join("empty");
        fs::write(&empty, "\n").unwrap();
        let error = read(SPEC, None, Some(&empty)).unwrap_err();
        assert!(matches!(error, SecretError::Empty { .. }), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_relative_or_store_path_is_an_error() {
        assert!(matches!(
            read(SPEC, None, None),
            Err(SecretError::Missing(_))
        ));
        for path in ["token", "/nix/store/abc-token"] {
            let error = read(SPEC, None, Some(Path::new(path))).unwrap_err();
            assert!(matches!(error, SecretError::Path(_)), "{path}");
        }
    }
}
