//! TLS setup shared by the Angelia programs, per ADR 0034.
//!
//! Each program calls [`install_crypto_provider`] at the top of `main`, before
//! anything builds a rustls configuration. The TLS listener and every client,
//! such as the OTLP exporter, then use aws-lc-rs.

use rustls::crypto::aws_lc_rs;

/// Installs aws-lc-rs as the process default rustls crypto provider.
///
/// A later call leaves the installed provider in place, so tests can call it
/// as often as they like.
pub fn install_crypto_provider() {
    // `install_default` fails only when a default is already set, and every
    // caller in this workspace sets the same provider.
    let _ = aws_lc_rs::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;
    use rustls::crypto::CryptoProvider;

    use super::*;

    fn kx_groups(provider: &CryptoProvider) -> Vec<NamedGroup> {
        provider
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect()
    }

    #[test]
    fn installs_aws_lc_rs_and_tolerates_a_second_call() {
        install_crypto_provider();
        install_crypto_provider();

        let installed = CryptoProvider::get_default().expect("a default is installed");
        assert_eq!(
            kx_groups(installed),
            kx_groups(&aws_lc_rs::default_provider())
        );
        assert!(kx_groups(installed).contains(&NamedGroup::X25519MLKEM768));
    }
}
