//! The TLS configuration of the listener, from `tls.certificate` and the
//! `tls.key` secret, on the process default provider of ADR 0034.

use std::path::PathBuf;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use secrecy::ExposeSecret as _;
use tokio_rustls::TlsAcceptor;

use crate::config::Tls;
use crate::secret::SecretOrigin;

/// Why the TLS configuration could not be built. No variant carries key material.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("cannot read the certificate chain `tls.certificate` at {}: {reason}", path.display())]
    Certificate { path: PathBuf, reason: String },

    #[error("`tls.certificate` at {} holds no PEM certificate", path.display())]
    NoCertificate { path: PathBuf },

    // The PEM parser can quote a line of its input, so its message is left out.
    #[error("the TLS key from {origin} is not a PEM private key")]
    Key { origin: SecretOrigin },

    #[error(
        "no rustls crypto provider is installed. Call `angelia_tls::install_crypto_provider` first"
    )]
    NoProvider,

    #[error("the TLS certificate and key do not form a usable pair: {0}")]
    Rustls(#[from] rustls::Error),
}

/// Builds the acceptor for `tls`. The listener offers HTTP/1.1 through ALPN,
/// since WebSocket upgrades run over HTTP/1.1.
///
/// The configuration uses the process default provider, so
/// [`angelia_tls::install_crypto_provider`] must have run first.
pub fn acceptor(tls: &Tls) -> Result<TlsAcceptor, TlsError> {
    let certificate_error = |reason: String| TlsError::Certificate {
        path: tls.certificate.clone(),
        reason,
    };
    let chain = CertificateDer::pem_file_iter(&tls.certificate)
        .map_err(|error| certificate_error(error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| certificate_error(error.to_string()))?;
    if chain.is_empty() {
        return Err(TlsError::NoCertificate {
            path: tls.certificate.clone(),
        });
    }
    let key = PrivateKeyDer::from_pem_slice(tls.key.value.expose_secret()).map_err(|_| {
        TlsError::Key {
            origin: tls.key.origin.clone(),
        }
    })?;

    let provider = CryptoProvider::get_default().ok_or(TlsError::NoProvider)?;
    let mut config = ServerConfig::builder_with_provider(Arc::clone(provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use secrecy::SecretSlice;

    use super::*;
    use crate::secret::Resolved;
    use crate::test_support::TempDir;

    fn tls(dir: &TempDir, certificate: &str, key: &str) -> Tls {
        Tls {
            certificate: dir.write("cert.pem", certificate),
            key: Resolved {
                value: SecretSlice::from(key.as_bytes().to_vec()),
                origin: SecretOrigin::File(dir.path().join("key.pem")),
            },
        }
    }

    #[test]
    fn a_matching_pair_builds_an_acceptor() {
        angelia_tls::install_crypto_provider();
        let dir = TempDir::new();
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let config = tls(
            &dir,
            &generated.cert.pem(),
            &generated.signing_key.serialize_pem(),
        );
        acceptor(&config).unwrap();
    }

    #[test]
    fn errors_name_the_file_and_never_the_key() {
        angelia_tls::install_crypto_provider();
        let dir = TempDir::new();
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate = generated.cert.pem();

        let empty = tls(&dir, "", "irrelevant");
        assert!(matches!(
            acceptor(&empty),
            Err(TlsError::NoCertificate { .. })
        ));

        let secret = "-----BEGIN PRIVATE KEY-----\nsecret-key-material\n";
        let error = acceptor(&tls(&dir, &certificate, secret)).err().unwrap();
        assert!(matches!(error, TlsError::Key { .. }), "{error}");
        assert!(!error.to_string().contains("secret-key-material"));

        let other = rcgen::KeyPair::generate().unwrap().serialize_pem();
        let error = acceptor(&tls(&dir, &certificate, &other)).err().unwrap();
        assert!(matches!(error, TlsError::Rustls(_)), "{error}");
    }
}
