//! The one loader every coordinator secret goes through, as ADR 0012 requires.
//!
//! A secret is never a configuration value. It is read at start from the
//! systemd credential of the same name in `$CREDENTIALS_DIRECTORY`, or from the
//! path held by its `*File` option.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use secrecy::{SecretSlice, SecretString};

/// A secret the coordinator reads, named once for its credential and its option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretSpec {
    /// Credential name in `$CREDENTIALS_DIRECTORY`, and the configuration key
    /// that is rejected when a literal value is set under it.
    pub name: &'static str,
    /// Configuration key holding the path of the file that holds the secret.
    pub file_option: &'static str,
}

/// Password for the Postgres role in `database.url`.
pub const DATABASE_PASSWORD: SecretSpec = SecretSpec {
    name: "database.password",
    file_option: "database.passwordFile",
};

/// Bootstrap token for the local owner account from ADR 0011.
pub const BOOTSTRAP_TOKEN: SecretSpec = SecretSpec {
    name: "bootstrapToken",
    file_option: "bootstrapTokenFile",
};

/// Private key matching `tls.certificate`.
pub const TLS_KEY: SecretSpec = SecretSpec {
    name: "tls.key",
    file_option: "tls.keyFile",
};

/// Every secret the coordinator knows, which the literal-value check walks.
pub const ALL: [SecretSpec; 3] = [DATABASE_PASSWORD, BOOTSTRAP_TOKEN, TLS_KEY];

/// Where a resolved secret was read from. The path is shown in logs, the value never is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretOrigin {
    /// A systemd credential in `$CREDENTIALS_DIRECTORY`.
    Credential(PathBuf),
    /// The file named by the secret's `*File` option.
    File(PathBuf),
}

impl fmt::Display for SecretOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Credential(path) => write!(f, "credential {}", path.display()),
            Self::File(path) => write!(f, "file {}", path.display()),
        }
    }
}

/// A secret value with the place it came from. `Debug` prints the origin and redacts the value.
pub struct Resolved<T> {
    pub value: T,
    pub origin: SecretOrigin,
}

impl<T> fmt::Debug for Resolved<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolved")
            .field("value", &REDACTED)
            .field("origin", &self.origin)
            .finish()
    }
}

/// The text shown in place of every secret value.
pub const REDACTED: &str = "[redacted]";

/// Errors from reading a secret. None of them carries the secret's contents.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("`{option}` must be an absolute path")]
    RelativePath { option: &'static str },

    #[error(
        "`{option}` points into /nix/store, which is world-readable, so the secret was evaluated into the store"
    )]
    InNixStore { option: &'static str },

    #[error("cannot read `{name}` from {origin}: {source}")]
    Read {
        name: &'static str,
        origin: SecretOrigin,
        #[source]
        source: io::Error,
    },

    #[error("`{name}` from {origin} is empty")]
    Empty {
        name: &'static str,
        origin: SecretOrigin,
    },

    #[error("`{name}` from {origin} is not valid UTF-8")]
    NotUtf8 {
        name: &'static str,
        origin: SecretOrigin,
    },
}

/// Resolves secrets from `$CREDENTIALS_DIRECTORY` first and their `*File` path second.
///
/// The credential wins because under systemd `LoadCredential` the service may
/// not be allowed to read the original path, which is the reason to pass it as
/// a credential at all.
#[derive(Debug, Clone, Default)]
pub struct SecretLoader {
    credentials_dir: Option<PathBuf>,
}

impl SecretLoader {
    pub fn new(credentials_dir: Option<PathBuf>) -> Self {
        Self { credentials_dir }
    }

    /// Checks a `*File` path without reading it.
    pub fn check_path(spec: &SecretSpec, file: &Path) -> Result<(), SecretError> {
        if !file.is_absolute() {
            return Err(SecretError::RelativePath {
                option: spec.file_option,
            });
        }
        if file.starts_with("/nix/store") {
            return Err(SecretError::InNixStore {
                option: spec.file_option,
            });
        }
        Ok(())
    }

    /// Returns true when the credential for `spec` exists.
    pub fn has_credential(&self, spec: &SecretSpec) -> bool {
        self.credential_path(spec)
            .is_some_and(|path| path.is_file())
    }

    /// Reads a secret as raw bytes, or returns `None` when neither source is configured.
    pub fn load_bytes(
        &self,
        spec: &SecretSpec,
        file: Option<&Path>,
    ) -> Result<Option<Resolved<SecretSlice<u8>>>, SecretError> {
        Ok(self.read(spec, file)?.map(|(bytes, origin)| Resolved {
            value: SecretSlice::from(bytes),
            origin,
        }))
    }

    /// Reads a secret as UTF-8 text with one trailing line ending removed.
    pub fn load_string(
        &self,
        spec: &SecretSpec,
        file: Option<&Path>,
    ) -> Result<Option<Resolved<SecretString>>, SecretError> {
        let Some((bytes, origin)) = self.read(spec, file)? else {
            return Ok(None);
        };
        let mut text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Err(SecretError::NotUtf8 {
                    name: spec.name,
                    origin,
                });
            }
        };
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        if text.is_empty() {
            return Err(SecretError::Empty {
                name: spec.name,
                origin,
            });
        }
        Ok(Some(Resolved {
            value: SecretString::from(text),
            origin,
        }))
    }

    fn credential_path(&self, spec: &SecretSpec) -> Option<PathBuf> {
        self.credentials_dir.as_ref().map(|dir| dir.join(spec.name))
    }

    fn read(
        &self,
        spec: &SecretSpec,
        file: Option<&Path>,
    ) -> Result<Option<(Vec<u8>, SecretOrigin)>, SecretError> {
        if let Some(file) = file {
            Self::check_path(spec, file)?;
        }
        let origin = match self.credential_path(spec).filter(|path| path.is_file()) {
            Some(path) => SecretOrigin::Credential(path),
            None => match file {
                Some(file) => SecretOrigin::File(file.to_owned()),
                None => return Ok(None),
            },
        };
        let path = match &origin {
            SecretOrigin::Credential(path) | SecretOrigin::File(path) => path,
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(source) => {
                return Err(SecretError::Read {
                    name: spec.name,
                    origin,
                    source,
                });
            }
        };
        if bytes.is_empty() {
            return Err(SecretError::Empty {
                name: spec.name,
                origin,
            });
        }
        Ok(Some((bytes, origin)))
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn reads_the_file_option_and_trims_one_line_ending() {
        let dir = TempDir::new();
        let file = dir.write("password", "hunter2\r\n");
        let loader = SecretLoader::new(None);

        let secret = loader
            .load_string(&DATABASE_PASSWORD, Some(&file))
            .unwrap()
            .unwrap();

        assert_eq!(secret.value.expose_secret(), "hunter2");
        assert_eq!(secret.origin, SecretOrigin::File(file));
    }

    #[test]
    fn credential_takes_precedence_over_the_file_option() {
        let dir = TempDir::new();
        let file = dir.write("password", "from-file\n");
        let credentials = dir.subdir("credentials");
        let credential = credentials.write("database.password", "from-credential\n");
        let loader = SecretLoader::new(Some(credentials.path().to_owned()));

        let secret = loader
            .load_string(&DATABASE_PASSWORD, Some(&file))
            .unwrap()
            .unwrap();

        assert_eq!(secret.value.expose_secret(), "from-credential");
        assert_eq!(secret.origin, SecretOrigin::Credential(credential));
    }

    #[test]
    fn credential_alone_is_enough() {
        let dir = TempDir::new();
        dir.write("tls.key", "-----BEGIN PRIVATE KEY-----\n");
        let loader = SecretLoader::new(Some(dir.path().to_owned()));

        let key = loader.load_bytes(&TLS_KEY, None).unwrap().unwrap();

        assert_eq!(key.value.expose_secret(), b"-----BEGIN PRIVATE KEY-----\n");
    }

    #[test]
    fn missing_credential_falls_back_to_the_file_option() {
        let dir = TempDir::new();
        let file = dir.write("token", "abc");
        let empty = dir.subdir("credentials");
        let loader = SecretLoader::new(Some(empty.path().to_owned()));

        let token = loader
            .load_string(&BOOTSTRAP_TOKEN, Some(&file))
            .unwrap()
            .unwrap();

        assert_eq!(token.origin, SecretOrigin::File(file));
    }

    #[test]
    fn unset_secret_resolves_to_none() {
        let loader = SecretLoader::new(None);
        assert!(
            loader
                .load_string(&BOOTSTRAP_TOKEN, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_relative_and_store_paths() {
        let loader = SecretLoader::new(None);

        let relative = loader.load_string(&DATABASE_PASSWORD, Some(Path::new("hunter2")));
        assert!(matches!(relative, Err(SecretError::RelativePath { .. })));
        assert!(!relative.unwrap_err().to_string().contains("hunter2"));

        let store = loader.load_string(
            &DATABASE_PASSWORD,
            Some(Path::new("/nix/store/abc-secret/password")),
        );
        assert!(matches!(store, Err(SecretError::InNixStore { .. })));
    }

    #[test]
    fn rejects_missing_and_empty_files() {
        let dir = TempDir::new();
        let loader = SecretLoader::new(None);

        let missing = loader.load_string(&DATABASE_PASSWORD, Some(&dir.path().join("absent")));
        assert!(matches!(missing, Err(SecretError::Read { .. })));

        let empty = dir.write("empty", "\n");
        let result = loader.load_string(&DATABASE_PASSWORD, Some(&empty));
        assert!(matches!(result, Err(SecretError::Empty { .. })));
    }

    #[test]
    fn debug_redacts_the_value() {
        let dir = TempDir::new();
        let file = dir.write("token", "s3cret-token");
        let token = SecretLoader::new(None)
            .load_string(&BOOTSTRAP_TOKEN, Some(&file))
            .unwrap()
            .unwrap();

        let debug = format!("{token:?}");
        assert!(!debug.contains("s3cret-token"));
        assert!(debug.contains(REDACTED));
    }
}
