//! TLS certificate generation for the HTTP/3 (QUIC) server.
//!
//! The listener's TLS is ahma's strict profile (SPEC R-CRYPTO.6): TLS 1.3, hybrid
//! post-quantum key exchange only, an ECDSA P-384 certificate, and no early data.
//!
//! Prefers loading the persistent certificate from `~/.ahma/tls/` (managed by
//! [`ahma_common::local_tls`]).  Falls back to generating a fresh ephemeral
//! self-signed certificate when the persistent store is unavailable (e.g. on
//! first run before `ahma tls init` has been called, or when the directory is
//! not writable).
//!
//! The certificate DER bytes are exported so test clients can add them to their
//! trust stores via `reqwest::ClientBuilder::add_root_certificate()`.

use anyhow::{Context, Result};
use std::sync::Arc;

/// Self-signed TLS certificate and private key for the QUIC server.
pub struct SelfSignedCert {
    /// DER-encoded certificate bytes (for rustls and for exporting to clients).
    pub cert_der: Vec<u8>,
    /// DER-encoded private key bytes (for rustls).
    pub key_der: Vec<u8>,
}

/// Load the persistent TLS certificate from `~/.ahma/tls/`, generating new
/// material if the directory is empty.
///
/// Falls back to an ephemeral self-signed certificate on any I/O or generation
/// error so that the QUIC endpoint always starts.
pub fn load_or_generate() -> SelfSignedCert {
    let config = ahma_common::local_tls::LocalTlsConfig::from_env();
    match ahma_common::local_tls::provision_if_needed(&config) {
        Ok(certs) => {
            tracing::info!(
                "QUIC: using persistent TLS certificate from {}",
                config.dir.display()
            );
            SelfSignedCert {
                cert_der: certs.cert_der,
                key_der: certs.key_der,
            }
        }
        Err(e) => {
            tracing::warn!(
                "QUIC: could not load/generate persistent TLS cert ({}); \
                 using ephemeral certificate. Run `ahma tls init` to persist it.",
                e
            );
            generate_self_signed_cert().unwrap_or_else(|e2| {
                // This should never happen — key generation is infallible in practice.
                panic!("QUIC: failed to generate ephemeral self-signed cert: {e2}");
            })
        }
    }
}

/// Generate a self-signed TLS certificate valid for `127.0.0.1` and `localhost`, of the
/// same kind as the stored one: ECDSA P-384 with SHA-384 (SPEC R-CRYPTO.6).
pub fn generate_self_signed_cert() -> Result<SelfSignedCert> {
    let certs = ahma_common::local_tls::generate_self_signed()?;
    Ok(SelfSignedCert {
        cert_der: certs.cert_der,
        key_der: certs.key_der,
    })
}

/// Build a rustls `ServerConfig` suitable for HTTP/3 (QUIC) with the given certificate.
pub fn build_quic_tls_config(cert: &SelfSignedCert) -> Result<Arc<rustls::ServerConfig>> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let cert_der = CertificateDer::from(cert.cert_der.clone());
    let key_der = PrivateKeyDer::try_from(cert.key_der.clone())
        .map_err(|e| anyhow::anyhow!("Invalid private key DER: {}", e))?;

    // ahma's own provider, with hybrid key exchange only (SPEC R-CRYPTO.6): ahma is the
    // server here and its clients all have the hybrid, so no classical group is offered.
    // Passed explicitly rather than relying on `ServerConfig::builder()`'s process
    // default, so this config does not depend on whether some other component installed
    // a provider first.
    let provider = Arc::new(ahma_common::tls_profile::local_listener_provider());
    let mut tls_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("Failed to build TLS server config with TLS 1.3")?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .context("Failed to build TLS server config")?;

    // No early data (0-RTT): whoever records it can replay it, and no client ahma
    // ships sends any (SPEC R-CRYPTO.6). Zero is also `rustls`'s default; it is stated
    // so that turning it back on is a visible change.
    tls_config.max_early_data_size = 0;
    // HTTP/3 requires the h3 ALPN token.
    tls_config.alpn_protocols = vec![b"h3".to_vec()];

    Ok(Arc::new(tls_config))
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Install ahma's TLS profile as the process default if not already set.
    /// `build_quic_tls_config` passes the provider explicitly, so this is only a
    /// defensive no-op guard; harmless if a provider is already installed.
    fn ensure_crypto_provider() {
        let _ = ahma_common::tls_profile::install_default();
    }

    /// The QUIC listener offers hybrid key exchange and nothing else (SPEC R-CRYPTO.6).
    #[test]
    fn build_quic_tls_config_offers_hybrid_key_exchange_only() {
        let cert = generate_self_signed_cert().expect("generation should succeed");
        let config = build_quic_tls_config(&cert).expect("valid cert should build a config");
        let offered: Vec<_> = config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|g| g.name())
            .collect();
        assert_eq!(offered, vec![rustls::NamedGroup::X25519MLKEM768]);
        assert_eq!(
            offered,
            ahma_common::tls_profile::local_listener_group_names()
        );
    }

    #[test]
    fn generate_self_signed_cert_produces_valid_der() {
        let cert = generate_self_signed_cert().expect("generation should succeed");
        assert!(!cert.cert_der.is_empty(), "cert_der must be non-empty");
        assert!(!cert.key_der.is_empty(), "key_der must be non-empty");
        // A DER-encoded X.509 certificate is a SEQUENCE, whose tag byte is 0x30.
        assert_eq!(
            cert.cert_der[0], 0x30,
            "cert_der should start with the DER SEQUENCE tag 0x30"
        );
    }

    /// The ephemeral certificate is the same kind as the stored one (SPEC R-CRYPTO.6).
    #[test]
    fn generate_self_signed_cert_uses_a_p384_key() {
        let cert = generate_self_signed_cert().expect("generation should succeed");
        assert_eq!(
            ahma_common::local_tls::key_kind(&cert.key_der),
            ahma_common::local_tls::LocalKeyKind::EcdsaP384
        );
    }

    /// Early data (0-RTT) can be replayed by anyone who recorded it, and nothing ahma
    /// ships sends any, so the listener accepts none (SPEC R-CRYPTO.6).
    #[test]
    fn build_quic_tls_config_sets_h3_alpn_and_accepts_no_early_data() {
        ensure_crypto_provider();
        let cert = generate_self_signed_cert().expect("generation should succeed");
        let config = build_quic_tls_config(&cert).expect("valid cert should build a config");

        assert!(
            config.alpn_protocols.contains(&b"h3".to_vec()),
            "alpn_protocols must contain the h3 token"
        );
        assert_eq!(config.max_early_data_size, 0, "early data must be off");
    }

    /// quinn accepts the TLS config: TLS 1.3, a QUIC-capable cipher suite, and an
    /// early-data size it allows.
    #[test]
    fn the_quic_tls_config_is_accepted_by_quinn() {
        let cert = generate_self_signed_cert().expect("generation should succeed");
        let config = build_quic_tls_config(&cert).expect("valid cert should build a config");
        crate::quic::build_quinn_server_config(config).expect("quinn accepts the config");
    }

    #[test]
    fn build_quic_tls_config_rejects_invalid_key() {
        ensure_crypto_provider();
        let cert = generate_self_signed_cert().expect("generation should succeed");
        // Replace the private key with garbage DER so the build chain
        // (PrivateKeyDer::try_from / with_single_cert) fails.
        let bad = SelfSignedCert {
            cert_der: cert.cert_der,
            key_der: vec![0, 1, 2, 3],
        };
        let result = build_quic_tls_config(&bad);
        assert!(
            result.is_err(),
            "invalid private key DER must produce an Err"
        );
    }

    #[test]
    fn load_or_generate_returns_non_empty_cert() {
        // `LocalTlsConfig::from_env()` deliberately has NO env injection seam
        // (AHMA_TLS_DIR is retired/ignored). The only injectable seam is the
        // process-wide `set_dir_override`, which we point at a tempdir so the
        // Ok branch (load/generate persistent material) is exercised
        // deterministically without touching the real ~/.ahma/tls directory.
        let tmp = tempfile::tempdir().expect("tempdir");
        ahma_common::local_tls::LocalTlsConfig::set_dir_override(tmp.path().join("tls"));

        let cert = load_or_generate();
        assert!(!cert.cert_der.is_empty(), "cert_der must be non-empty");
        assert!(!cert.key_der.is_empty(), "key_der must be non-empty");
        assert_eq!(
            cert.cert_der[0], 0x30,
            "cert_der should start with the DER SEQUENCE tag 0x30"
        );

        // Keep the tempdir alive until after the cert has been read.
        drop(tmp);
    }
}
