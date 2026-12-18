//! The TLS profile ahma speaks: one place that names the key-exchange groups ahma
//! offers, and in what order (SPEC R-CRYPTO.3).
//!
//! ## Why this is not left to the library default
//!
//! Key exchange is the part of TLS an eavesdropper can attack later: traffic recorded
//! today can be decrypted whenever the key exchange that protected it is broken. A hybrid
//! group runs a classical exchange and a post-quantum one together, and the session key
//! depends on both, so an attacker has to break both. `rustls` prefers a hybrid by
//! default since 0.23.48 (R-CRYPTO.2), but a default is somebody else's decision and
//! changes without telling us. ahma states its own order here, a test pins it, and a
//! second test runs a real handshake and checks what was negotiated.
//!
//! ## How it reaches every connection
//!
//! [`install_default`] makes the profile the process-wide `rustls` default. `reqwest`
//! reads that default when it builds a client, and `sigstore`'s TUF client installs its
//! own only when none is present, so one call at the top of `main` covers every HTTPS
//! client ahma constructs, with no change at the places that construct them. A server
//! ahma runs itself passes [`crypto_provider`] explicitly.
//!
//! A program that embeds ahma's crates as a library and wants the same profile calls
//! [`install_default`] before it opens its first connection.

use rustls::NamedGroup;
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};

/// The key-exchange groups ahma offers, most preferred first.
///
/// 1. `X25519MLKEM768`: the hybrid. X25519 and ML-KEM-768 (FIPS 203) together, so the
///    session key holds unless both are broken. It is the hybrid servers deploy today.
/// 2. `secp384r1`: the strongest classical group, for a server with no post-quantum
///    support. P-384 is the curve the NSA's interim list (CNSA 1.0) keeps.
/// 3. `X25519`, then `secp256r1`: the 256-bit curves, last, and only because servers
///    ahma cannot do without accept nothing else. Measured 2026-12-18: `github.com`,
///    `api.github.com` and `raw.githubusercontent.com` refuse both groups above, so
///    without these two `ahma update` could not reach its own releases. A server
///    that has either group above never gets this far down the list.
///
/// The client sends a key share for the first group only. A server that wants another
/// asks for it, which costs one extra round trip and nothing else.
pub fn key_exchange_groups() -> Vec<&'static dyn SupportedKxGroup> {
    use aws_lc_rs::kx_group::{SECP256R1, SECP384R1, X25519, X25519MLKEM768};
    vec![X25519MLKEM768, SECP384R1, X25519, SECP256R1]
}

/// The names of [`key_exchange_groups`], in the same order.
pub fn key_exchange_group_names() -> Vec<NamedGroup> {
    key_exchange_groups().iter().map(|g| g.name()).collect()
}

/// The `aws-lc-rs` provider (SPEC R-CRYPTO.1) with ahma's key-exchange order.
pub fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: key_exchange_groups(),
        ..aws_lc_rs::default_provider()
    }
}

/// Make ahma's profile the process-wide `rustls` default.
///
/// Returns `true` when the process default offers ahma's groups in ahma's order
/// afterwards: this call installed it, or an earlier call did. `false` means a
/// different provider was installed first and is still in force, which the caller
/// should report: connections made through the default are then not on ahma's profile.
pub fn install_default() -> bool {
    match crypto_provider().install_default() {
        Ok(()) => true,
        Err(already_installed) => offers_ahma_groups(&already_installed),
    }
}

/// Whether `provider` offers exactly ahma's key-exchange groups, in ahma's order.
fn offers_ahma_groups(provider: &CryptoProvider) -> bool {
    provider
        .kx_groups
        .iter()
        .map(|g| g.name())
        .eq(key_exchange_group_names())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeouts::{TestTimeouts, TimeoutCategory};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};
    use std::io::{Read, Write};
    use std::sync::Arc;

    /// A self-signed certificate for `localhost` and `127.0.0.1`, and its key.
    fn localhost_identity() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
        let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
        ])
        .expect("self-signed certificate");
        let key = PrivateKeyDer::try_from(signing_key.serialize_der()).expect("private key DER");
        (cert.der().clone(), key)
    }

    fn server_config(
        provider: CryptoProvider,
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
    ) -> Arc<ServerConfig> {
        Arc::new(
            ServerConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .expect("TLS 1.3 server")
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .expect("server certificate"),
        )
    }

    fn client_config(
        provider: CryptoProvider,
        trusted: CertificateDer<'static>,
    ) -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(trusted).expect("trust anchor");
        Arc::new(
            ClientConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .expect("TLS 1.3 client")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    /// Run a handshake in memory, with no socket, and return the key-exchange group
    /// the two ends settled on.
    fn negotiate(client: Arc<ClientConfig>, server: Arc<ServerConfig>) -> NamedGroup {
        let name = ServerName::try_from("localhost").expect("server name");
        let mut client = ClientConnection::new(client, name).expect("client connection");
        let mut server = ServerConnection::new(server).expect("server connection");
        let mut wire = Vec::new();
        // A TLS 1.3 handshake is two flights, three when the server asks the client
        // for a different key share. Ten rounds is far more than any of those needs.
        for _ in 0..10 {
            if !client.is_handshaking() && !server.is_handshaking() {
                break;
            }
            wire.clear();
            while client.wants_write() {
                client.write_tls(&mut wire).expect("client writes");
            }
            let mut unread = &wire[..];
            while !unread.is_empty() {
                server.read_tls(&mut unread).expect("server reads");
                server
                    .process_new_packets()
                    .expect("server accepts the client's flight");
            }
            wire.clear();
            while server.wants_write() {
                server.write_tls(&mut wire).expect("server writes");
            }
            let mut unread = &wire[..];
            while !unread.is_empty() {
                client.read_tls(&mut unread).expect("client reads");
                client
                    .process_new_packets()
                    .expect("client accepts the server's flight");
            }
        }
        assert!(
            !client.is_handshaking() && !server.is_handshaking(),
            "the handshake did not finish"
        );
        let group = client
            .negotiated_key_exchange_group()
            .expect("a finished handshake has a key-exchange group")
            .name();
        assert_eq!(
            server.negotiated_key_exchange_group().map(|g| g.name()),
            Some(group),
            "both ends report the same group"
        );
        group
    }

    /// The order is the rule (R-CRYPTO.3): the hybrid first, then P-384 ahead of the
    /// two 256-bit curves. A change here is a change to what ahma offers every server.
    #[test]
    fn ahma_offers_the_hybrid_group_first_and_p384_before_the_256_bit_curves() {
        assert_eq!(
            key_exchange_group_names(),
            vec![
                NamedGroup::X25519MLKEM768,
                NamedGroup::secp384r1,
                NamedGroup::X25519,
                NamedGroup::secp256r1,
            ]
        );
        assert_eq!(
            crypto_provider()
                .kx_groups
                .iter()
                .map(|g| g.name())
                .collect::<Vec<_>>(),
            key_exchange_group_names(),
            "the provider carries exactly the profile's groups"
        );
    }

    #[test]
    fn two_ahma_endpoints_negotiate_the_hybrid_group() {
        let (cert, key) = localhost_identity();
        let group = negotiate(
            client_config(crypto_provider(), cert.clone()),
            server_config(crypto_provider(), cert, key),
        );
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    }

    /// A server with no post-quantum support still gets the strongest classical group
    /// ahma has, even though ahma's first key share was for the hybrid.
    #[test]
    fn a_server_that_only_has_p384_is_reached_on_p384() {
        let (cert, key) = localhost_identity();
        let classical_server = CryptoProvider {
            kx_groups: vec![aws_lc_rs::kx_group::SECP384R1],
            ..aws_lc_rs::default_provider()
        };
        let group = negotiate(
            client_config(crypto_provider(), cert.clone()),
            server_config(classical_server, cert, key),
        );
        assert_eq!(group, NamedGroup::secp384r1);
    }

    #[test]
    fn install_default_makes_the_profile_the_process_default_and_is_idempotent() {
        assert!(install_default(), "nothing was installed before this");
        let installed = CryptoProvider::get_default().expect("a default is installed");
        assert_eq!(
            installed
                .kx_groups
                .iter()
                .map(|g| g.name())
                .collect::<Vec<_>>(),
            key_exchange_group_names()
        );
        assert!(install_default(), "a second call finds its own profile");
    }

    /// The end the rest of ahma actually uses: a `reqwest` client built the ordinary
    /// way, against a TLS server on a real socket that offers every group `rustls` has.
    /// What the server saw negotiated is the hybrid.
    #[tokio::test]
    async fn a_reqwest_client_negotiates_the_hybrid_group() {
        assert!(install_default());
        let (cert, key) = localhost_identity();
        let config = server_config(aws_lc_rs::default_provider(), cert.clone(), key);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = listener.local_addr().expect("local address").port();
        let (negotiated_tx, negotiated_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("the client connects");
            let mut conn = ServerConnection::new(config).expect("server connection");
            while conn.is_handshaking() {
                conn.complete_io(&mut tcp).expect("handshake");
            }
            negotiated_tx
                .send(conn.negotiated_key_exchange_group().map(|g| g.name()))
                .expect("the test is still waiting");
            let mut tls = rustls::Stream::new(&mut conn, &mut tcp);
            let mut head = Vec::new();
            let mut chunk = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = tls.read(&mut chunk).expect("request head");
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&chunk[..n]);
            }
            tls.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .expect("response");
            tls.conn.send_close_notify();
            tls.flush().expect("flush");
        });

        let client = reqwest::Client::builder()
            .tls_certs_only([reqwest::Certificate::from_der(&cert).expect("certificate")])
            .build()
            .expect("reqwest client");
        let body = tokio::time::timeout(TestTimeouts::get(TimeoutCategory::HttpRequest), async {
            client
                .get(format!("https://127.0.0.1:{port}/"))
                .send()
                .await
                .expect("the request reaches the server")
                .text()
                .await
                .expect("response body")
        })
        .await
        .expect("the request finishes in time");
        assert_eq!(body, "ok");

        let negotiated = negotiated_rx
            .recv_timeout(TestTimeouts::get(TimeoutCategory::Quick))
            .expect("the server reports what was negotiated");
        assert_eq!(negotiated, Some(NamedGroup::X25519MLKEM768));
        server.join().expect("server thread");
    }
}
