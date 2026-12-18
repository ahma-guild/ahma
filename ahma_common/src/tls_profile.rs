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
//! ahma runs itself passes [`local_listener_provider`] explicitly: the same profile
//! with the classical groups taken out (SPEC R-CRYPTO.6).
//!
//! A program that embeds ahma's crates as a library and wants the same profile calls
//! [`install_default`] before it opens its first connection.
//!
//! ## TLS 1.3 is the floor (SPEC R-CRYPTO.5)
//!
//! The profile has no TLS 1.2 cipher suites, so a connection is TLS 1.3 or it fails.
//! [`explain_failure`] turns that failure into the host, the reason and the one
//! setting that allows it. A host the user lists under `tls.allow_tls12` can be
//! reached over TLS 1.2 by a client built with [`http_client_builder`]; every use is
//! recorded ([`tls12_hosts_used`]) and announced once ([`tls12_notice`]).

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    AlertDescription, ClientConfig, DigitallySignedStruct, NamedGroup, PeerIncompatible,
    ProtocolVersion, SignatureScheme,
};
use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// The settings key that lists hosts allowed to use TLS 1.2 (SPEC R-CRYPTO.5).
pub const ALLOW_TLS12_KEY: &str = "tls.allow_tls12";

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

/// The `aws-lc-rs` provider (SPEC R-CRYPTO.1) with ahma's key-exchange order and
/// TLS 1.3 cipher suites only (SPEC R-CRYPTO.5).
///
/// Leaving the TLS 1.2 suites out is what makes TLS 1.3 the floor: a client built on
/// this provider does not offer TLS 1.2 whatever versions its builder asks for, so no
/// server and no attacker in the path can talk it down. TLS 1.2 matters here for one
/// reason: it cannot carry a hybrid key exchange at all.
pub fn crypto_provider() -> CryptoProvider {
    let mut provider = provider_with_tls12();
    provider
        .cipher_suites
        .retain(|suite| suite.version().version == ProtocolVersion::TLSv1_3);
    provider
}

/// The same provider with the TLS 1.2 cipher suites left in. Only ever used behind
/// [`Tls12Gate`], which decides host by host whether TLS 1.2 may be used.
fn provider_with_tls12() -> CryptoProvider {
    CryptoProvider {
        kx_groups: key_exchange_groups(),
        ..aws_lc_rs::default_provider()
    }
}

/// The key-exchange groups a listener offers when ahma runs it for ahma's own clients
/// (SPEC R-CRYPTO.6): hybrids, and nothing else.
///
/// [`key_exchange_groups`] ends in classical groups because ahma does not choose the
/// servers it has to reach. Here ahma is the server, every client it ships has the
/// hybrid, and so there is nothing a classical fallback would be for: a client that
/// cannot do a hybrid exchange is refused, not served with less.
pub fn local_listener_key_exchange_groups() -> Vec<&'static dyn SupportedKxGroup> {
    vec![aws_lc_rs::kx_group::X25519MLKEM768]
}

/// The names of [`local_listener_key_exchange_groups`], in the same order.
pub fn local_listener_group_names() -> Vec<NamedGroup> {
    local_listener_key_exchange_groups()
        .iter()
        .map(|g| g.name())
        .collect()
}

/// [`crypto_provider`] with [`local_listener_key_exchange_groups`] in place of the
/// client's list: for a listener ahma runs itself (SPEC R-CRYPTO.6).
pub fn local_listener_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: local_listener_key_exchange_groups(),
        ..crypto_provider()
    }
}

/// Make ahma's profile the process-wide `rustls` default.
///
/// Returns `true` when the process default is ahma's profile afterwards: this call
/// installed it, or an earlier call did. `false` means a different provider was
/// installed first and is still in force, which the caller should report: connections
/// made through the default are then not on ahma's profile.
pub fn install_default() -> bool {
    match crypto_provider().install_default() {
        Ok(()) => true,
        Err(already_installed) => is_ahma_profile(&already_installed),
    }
}

/// Whether `provider` offers exactly ahma's key-exchange groups, in ahma's order, and
/// no cipher suite older than TLS 1.3.
fn is_ahma_profile(provider: &CryptoProvider) -> bool {
    provider
        .kx_groups
        .iter()
        .map(|g| g.name())
        .eq(key_exchange_group_names())
        && provider
            .cipher_suites
            .iter()
            .all(|suite| suite.version().version == ProtocolVersion::TLSv1_3)
}

/// A builder for an HTTPS client that honours the user's TLS 1.2 list.
///
/// Use it in place of `reqwest::Client::builder()` wherever the far end is a host the
/// user chose: a model provider, an MCP server, a page to fetch. With an empty list
/// (the default) it *is* `reqwest::Client::builder()`: TLS 1.3 only, from the process
/// default. With hosts on the list, the client can also speak TLS 1.2, and its
/// certificate verifier refuses TLS 1.2 to every host that is not listed.
///
/// TLS options set on the returned builder (extra roots, accepting invalid
/// certificates) are ignored once hosts are listed, because the configuration is then
/// ahma's own. A client that needs those options talks to a server ahma runs, which
/// has TLS 1.3: build it with `reqwest::Client::builder()`.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let allowed = allowed_tls12_hosts();
    if allowed.is_empty() {
        return reqwest::Client::builder();
    }
    match rustls_platform_verifier::Verifier::new(Arc::new(provider_with_tls12())) {
        Ok(verifier) => reqwest::Client::builder()
            .use_preconfigured_tls(gated_client_config(allowed, Arc::new(verifier))),
        Err(error) => {
            // Fail closed: without the system verifier there is no safe TLS 1.2
            // configuration to offer, so the listed hosts stay unreachable.
            tracing::warn!(
                "could not read the system trust store ({error}); {ALLOW_TLS12_KEY} is not \
                 in effect and every connection requires TLS 1.3"
            );
            reqwest::Client::builder()
        }
    }
}

/// What one finished TLS handshake settled on, for a report (SPEC R-DOCTOR.14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    /// The protocol version.
    pub version: ProtocolVersion,
    /// The key-exchange group, when the library reports one.
    pub group: Option<NamedGroup>,
}

impl Negotiated {
    /// Whether the handshake finished on TLS 1.3.
    pub fn is_tls13(&self) -> bool {
        self.version == ProtocolVersion::TLSv1_3
    }

    /// Whether the key exchange has a post-quantum part: ML-KEM, alone or in a
    /// hybrid. Read from the group's name, so a hybrid a later `rustls` adds
    /// counts without a change here.
    pub fn post_quantum(&self) -> bool {
        self.group
            .is_some_and(|group| format!("{group:?}").contains("MLKEM"))
    }

    /// `TLS 1.3, X25519MLKEM768`.
    pub fn describe(&self) -> String {
        let version = match self.version {
            ProtocolVersion::TLSv1_3 => "TLS 1.3".to_string(),
            ProtocolVersion::TLSv1_2 => "TLS 1.2".to_string(),
            other => format!("{other:?}"),
        };
        match self.group {
            Some(group) => format!("{version}, {group:?}"),
            None => version,
        }
    }
}

/// Shake hands with `host:port` and report what the two ends settled on. Nothing is
/// sent after the handshake.
///
/// It offers ahma's own key-exchange groups (SPEC R-CRYPTO.3), and TLS 1.2 as well
/// as TLS 1.3: this measures what the server has, so a TLS 1.2-only server is
/// reported as that instead of as a bare failure. The certificate is checked
/// against the system trust store, as for any connection.
pub fn probe_endpoint(
    host: &str,
    port: u16,
    timeout: std::time::Duration,
) -> Result<Negotiated, String> {
    let verifier = rustls_platform_verifier::Verifier::new(Arc::new(provider_with_tls12()))
        .map_err(|e| format!("could not read the system trust store: {e}"))?;
    probe_with(Arc::new(verifier), host, port, timeout)
}

fn probe_with(
    verifier: Arc<dyn ServerCertVerifier>,
    host: &str,
    port: u16,
    timeout: std::time::Duration,
) -> Result<Negotiated, String> {
    use std::net::ToSocketAddrs;
    let config = ClientConfig::builder_with_provider(Arc::new(provider_with_tls12()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| format!("`{host}` is not a host name"))?;
    let address = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("no address for the name ({e})"))?
        .next()
        .ok_or("no address for the name")?;
    let mut tcp = std::net::TcpStream::connect_timeout(&address, timeout)
        .map_err(|e| format!("could not connect ({e})"))?;
    tcp.set_read_timeout(Some(timeout))
        .and_then(|()| tcp.set_write_timeout(Some(timeout)))
        .map_err(|e| e.to_string())?;
    let mut conn =
        rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp)
            .map_err(|e| format!("the handshake failed ({e})"))?;
    }
    let negotiated = Negotiated {
        version: conn
            .protocol_version()
            .ok_or("the handshake finished with no protocol version")?,
        group: conn.negotiated_key_exchange_group().map(|g| g.name()),
    };
    conn.send_close_notify();
    let _ = conn.complete_io(&mut tcp);
    Ok(negotiated)
}

/// The hosts `tls.allow_tls12` lists, read once per process from the user's settings
/// file. Inside the sandbox that file is unreadable, the list is empty, and TLS 1.3
/// is required of every host: the safe direction to fail in.
fn allowed_tls12_hosts() -> &'static [String] {
    static HOSTS: OnceLock<Vec<String>> = OnceLock::new();
    HOSTS.get_or_init(|| normalise_hosts(&crate::config::AhmaSettings::load().tls.allow_tls12))
}

/// The usable entries of a TLS 1.2 list: plain host names and IP addresses, lower
/// case, once each. A URL, a `host:port`, a wildcard or a path is dropped with a
/// warning, never widened into a rule the user did not write.
fn normalise_hosts(hosts: &[String]) -> Vec<String> {
    let mut usable: Vec<String> = Vec::new();
    for raw in hosts {
        let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        let is_name = !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !(is_name || host.parse::<IpAddr>().is_ok()) {
            tracing::warn!(
                "{ALLOW_TLS12_KEY}: ignoring {raw:?}; an entry is one host name or IP \
                 address, with no scheme, port, path or wildcard"
            );
        } else if !usable.contains(&host) {
            usable.push(host);
        }
    }
    usable
}

/// A client configuration that can speak TLS 1.2, and does so only with `allowed`.
///
/// `verifier` checks certificates; in production it is the system's verifier.
fn gated_client_config(allowed: &[String], verifier: Arc<dyn ServerCertVerifier>) -> ClientConfig {
    let gate = Tls12Gate {
        inner: verifier,
        allowed: normalise_hosts(allowed),
        in_flight: Mutex::new(HashMap::new()),
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider_with_tls12()))
        .with_safe_default_protocol_versions()
        .expect("the aws-lc-rs provider has cipher suites for TLS 1.2 and TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(gate))
        .with_no_client_auth();
    // `reqwest` sets these itself only on a configuration it built.
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config
}

/// Wraps the real certificate verifier and decides, host by host, whether a
/// handshake may finish on TLS 1.2 (SPEC R-CRYPTO.5).
///
/// A `rustls` client configuration cannot hold one protocol version per host, so the
/// decision is taken where both facts meet. The verifier is told the host when it
/// checks the certificate, and it is asked to check a *TLS 1.2* handshake signature
/// only when the server chose TLS 1.2. The gate remembers which host each
/// certificate was just checked for and answers the second question from the first.
/// Both happen before the client sends its key or a byte of the request.
///
/// It fails closed: a TLS 1.2 signature for a certificate the gate did not just
/// verify is refused. If two listed-and-unlisted hosts serve the same certificate at
/// the same instant, one may be let through on the other's listing; they are then
/// the same operator's server.
#[derive(Debug)]
struct Tls12Gate {
    inner: Arc<dyn ServerCertVerifier>,
    allowed: Vec<String>,
    /// Certificate (DER) to the host it was last verified for, for handshakes that
    /// have passed the certificate check and not yet the signature check.
    in_flight: Mutex<HashMap<Vec<u8>, String>>,
}

/// More handshakes than this between the two checks means entries are leaking
/// (handshakes abandoned in between); forgetting them only refuses, never allows.
const IN_FLIGHT_LIMIT: usize = 256;

impl ServerCertVerifier for Tls12Gate {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verified = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if in_flight.len() >= IN_FLIGHT_LIMIT {
            in_flight.clear();
        }
        in_flight.insert(
            end_entity.as_ref().to_vec(),
            server_name.to_str().to_ascii_lowercase(),
        );
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let host = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(cert.as_ref());
        match host {
            Some(host) if self.allowed.contains(&host) => {
                let valid = self.inner.verify_tls12_signature(message, cert, dss)?;
                note_tls12_use(&host);
                Ok(valid)
            }
            host => Err(Tls12Refused {
                host,
                certain: true,
            }
            .into()),
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(cert.as_ref());
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        self.inner.requires_raw_public_keys()
    }

    fn root_hint_subjects(&self) -> Option<&[rustls::DistinguishedName]> {
        self.inner.root_hint_subjects()
    }
}

/// ahma's refusal of a server that does not offer TLS 1.3. Its `Display` is the whole
/// explanation: why, what to ask for, and the one command that allows the host.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tls12Refused {
    host: Option<String>,
    /// Whether the TLS version is known to be the reason. A server that answers a
    /// TLS 1.3-only client with a bare `handshake_failure` has not said why.
    certain: bool,
}

impl std::fmt::Display for Tls12Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = self.host.as_deref().unwrap_or("the server");
        let listed = self.host.as_deref().unwrap_or("<host>");
        if self.certain {
            write!(
                f,
                "{host} does not offer TLS 1.3, and ahma refuses anything older by default: "
            )?;
        } else {
            write!(
                f,
                "{host} refused the TLS handshake. The usual reason is that it does not \
                 offer TLS 1.3, which ahma requires by default: "
            )?;
        }
        write!(
            f,
            "TLS 1.2 has no post-quantum key exchange, so traffic recorded today can be \
             read later if its key exchange is broken. Ask whoever runs {host} to turn \
             on TLS 1.3. To reach it as it is, allow that host alone, and ahma will say \
             so whenever it is used: ahma settings set {ALLOW_TLS12_KEY} '[\"{listed}\"]' \
             (the command replaces the list, so include any host already on it; restart \
             ahma afterwards)"
        )?;
        if !self.certain {
            write!(
                f,
                ". If it still fails with the host allowed, the server shares no cipher \
                 or key-exchange group with ahma"
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for Tls12Refused {}

impl From<Tls12Refused> for rustls::Error {
    fn from(refused: Tls12Refused) -> Self {
        rustls::Error::Other(rustls::OtherError(Arc::new(refused)))
    }
}

/// If `error` is a connection refused over the TLS version, the explanation to show
/// a person: the host, the reason, and the setting that allows it. `None` for every
/// other error. Looks through the whole chain, so pass the error as you received it.
pub fn explain_failure(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let host = requested_host(error);
    match find_tls_error(error)? {
        rustls::Error::Other(other) => other
            .0
            .downcast_ref::<Tls12Refused>()
            .map(|refused| refused.to_string()),
        // The server's answer to a client that offered TLS 1.3 only, and the two
        // ways `rustls` itself reports a server that chose an older version.
        rustls::Error::AlertReceived(AlertDescription::ProtocolVersion)
        | rustls::Error::PeerIncompatible(
            PeerIncompatible::ServerDoesNotSupportTls12Or13
            | PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig
            | PeerIncompatible::Tls12NotOffered
            | PeerIncompatible::Tls12NotOfferedOrEnabled,
        ) => Some(
            Tls12Refused {
                host,
                certain: true,
            }
            .to_string(),
        ),
        // What a real TLS 1.2-only server sends (measured 2026-12-18 against
        // OpenSSL-based servers): it has nothing in common with a TLS 1.3-only
        // offer and does not say which part. ahma offers every common cipher and
        // group, so the version is the likely part, and the text says "usual".
        rustls::Error::AlertReceived(AlertDescription::HandshakeFailure) => Some(
            Tls12Refused {
                host,
                certain: false,
            }
            .to_string(),
        ),
        _ => None,
    }
}

/// The `rustls` error inside `error`, however it was wrapped. An `io::Error` does not
/// list the error it carries as its `source`, so it is opened explicitly.
fn find_tls_error<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a rustls::Error> {
    if let Some(tls) = error.downcast_ref::<rustls::Error>() {
        return Some(tls);
    }
    if let Some(inner) = error
        .downcast_ref::<std::io::Error>()
        .and_then(|io| io.get_ref())
    {
        return find_tls_error(inner);
    }
    find_tls_error(error.source()?)
}

/// The host an HTTP request in `error`'s chain was for, when it says.
fn requested_host(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(url) = error
            .downcast_ref::<reqwest::Error>()
            .and_then(|http| http.url())
        {
            return url
                .host_str()
                .map(|host| host.trim_matches(['[', ']']).to_string());
        }
        cause = error.source();
    }
    None
}

/// Hosts this process has completed a TLS 1.2 handshake with, by the user's leave.
static TLS12_USED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Record a TLS 1.2 handshake with an allowed host, and say so the first time.
fn note_tls12_use(host: &str) {
    let first_time = TLS12_USED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(host.to_string());
    if first_time {
        tracing::warn!("{}", tls12_notice(host));
    }
}

/// What ahma says when it uses TLS 1.2 with `host` because the user allowed it.
pub fn tls12_notice(host: &str) -> String {
    format!(
        "{host} is connected over TLS 1.2, allowed by {ALLOW_TLS12_KEY}. This connection \
         is not post-quantum hardened: TLS 1.2 has no hybrid key exchange, so traffic \
         recorded today can be read later if its key exchange is broken. When {host} \
         offers TLS 1.3, remove it from the list."
    )
}

/// The hosts this process has used TLS 1.2 with, in name order: what `ahma doctor`
/// and any other surface reports as not post-quantum hardened.
pub fn tls12_hosts_used() -> Vec<String> {
    TLS12_USED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeouts::{TestTimeouts, TimeoutCategory};
    use rustls::client::WebPkiServerVerifier;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{
        AlertDescription, ClientConnection, ProtocolVersion, RootCertStore, ServerConfig,
        ServerConnection,
    };
    use std::io::{Read, Write};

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

    /// A server that speaks only `version`, with the groups `provider` has.
    fn server_config_for(
        version: &'static rustls::SupportedProtocolVersion,
        provider: CryptoProvider,
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
    ) -> Arc<ServerConfig> {
        Arc::new(
            ServerConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[version])
                .expect("server protocol version")
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .expect("server certificate"),
        )
    }

    fn server_config(
        provider: CryptoProvider,
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
    ) -> Arc<ServerConfig> {
        server_config_for(&rustls::version::TLS13, provider, cert, key)
    }

    /// A server as old as ahma can meet: TLS 1.2 and nothing newer.
    fn tls12_only_server(
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
    ) -> Arc<ServerConfig> {
        server_config_for(
            &rustls::version::TLS12,
            aws_lc_rs::default_provider(),
            cert,
            key,
        )
    }

    /// A verifier that trusts exactly `trusted`, standing in for the system trust store.
    fn verifier_trusting(trusted: CertificateDer<'static>) -> Arc<dyn ServerCertVerifier> {
        let mut roots = RootCertStore::empty();
        roots.add(trusted).expect("trust anchor");
        WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(aws_lc_rs::default_provider()),
        )
        .build()
        .expect("verifier")
    }

    /// A client built the way `reqwest` builds one: `provider`, and every protocol
    /// version the library would allow. What the provider leaves out is what is refused.
    fn client_config(
        provider: CryptoProvider,
        trusted: CertificateDer<'static>,
    ) -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(trusted).expect("trust anchor");
        Arc::new(
            ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .expect("client protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    #[derive(Debug)]
    struct Negotiated {
        version: ProtocolVersion,
        group: NamedGroup,
    }

    /// Run a handshake with `host` in memory, with no socket. `Err` is the client's
    /// own error: its refusal, or the alert the server refused it with.
    fn try_negotiate(
        client: Arc<ClientConfig>,
        server: Arc<ServerConfig>,
        host: &str,
    ) -> Result<Negotiated, rustls::Error> {
        let name = ServerName::try_from(host.to_string()).expect("server name");
        let mut client = ClientConnection::new(client, name)?;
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
            let mut server_refused = false;
            while !unread.is_empty() && !server_refused {
                server.read_tls(&mut unread).expect("server reads");
                server_refused = server.process_new_packets().is_err();
            }
            // A server that refused still has its alert to send, and the client's
            // reading of that alert is the error under test.
            wire.clear();
            while server.wants_write() {
                server.write_tls(&mut wire).expect("server writes");
            }
            let mut unread = &wire[..];
            while !unread.is_empty() {
                client.read_tls(&mut unread).expect("client reads");
                client.process_new_packets()?;
            }
            assert!(
                !server_refused,
                "the server refused and the client saw no error"
            );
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
        Ok(Negotiated {
            version: client
                .protocol_version()
                .expect("a finished handshake has a version"),
            group,
        })
    }

    fn negotiate(client: Arc<ClientConfig>, server: Arc<ServerConfig>) -> NamedGroup {
        try_negotiate(client, server, "localhost")
            .expect("the handshake succeeds")
            .group
    }

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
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

    /// A listener ahma runs for its own clients offers hybrids and nothing else
    /// (R-CRYPTO.6): there is no classical group to fall back to.
    #[test]
    fn a_local_listener_offers_hybrid_groups_only() {
        assert_eq!(
            local_listener_group_names(),
            vec![NamedGroup::X25519MLKEM768]
        );
        let provider = local_listener_provider();
        assert!(!provider.cipher_suites.is_empty());
        assert!(
            provider
                .cipher_suites
                .iter()
                .all(|suite| suite.version().version == ProtocolVersion::TLSv1_3)
        );
    }

    #[test]
    fn an_ahma_client_reaches_a_local_listener_on_the_hybrid() {
        let (cert, key) = localhost_identity();
        let server = server_config(local_listener_provider(), cert.clone(), key);
        let client = client_config(crypto_provider(), cert);
        assert_eq!(negotiate(client, server), NamedGroup::X25519MLKEM768);
    }

    /// The other half of "hybrid only": a client with every classical group ahma
    /// knows, and no hybrid, is turned away.
    #[test]
    fn a_local_listener_refuses_a_client_that_has_no_hybrid_group() {
        use aws_lc_rs::kx_group::{SECP256R1, SECP384R1, X25519};
        let (cert, key) = localhost_identity();
        let server = server_config(local_listener_provider(), cert.clone(), key);
        let classical = CryptoProvider {
            kx_groups: vec![SECP384R1, X25519, SECP256R1],
            ..aws_lc_rs::default_provider()
        };
        let refused = try_negotiate(client_config(classical, cert), server, "localhost")
            .expect_err("a client with no hybrid group is refused");
        assert_eq!(
            refused,
            rustls::Error::AlertReceived(AlertDescription::HandshakeFailure)
        );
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

    /// R-CRYPTO.5: the default profile cannot speak TLS 1.2 at all. It has no cipher
    /// suite for it, so no client built on the profile can be talked down to it.
    #[test]
    fn the_default_profile_has_tls13_cipher_suites_only() {
        let versions: Vec<_> = crypto_provider()
            .cipher_suites
            .iter()
            .map(|suite| suite.version().version)
            .collect();
        assert!(!versions.is_empty());
        assert!(
            versions.iter().all(|v| *v == ProtocolVersion::TLSv1_3),
            "found {versions:?}"
        );
    }

    #[test]
    fn a_tls12_only_server_is_refused_and_the_error_says_how_to_allow_it() {
        let (cert, key) = localhost_identity();
        let refused = try_negotiate(
            client_config(crypto_provider(), cert.clone()),
            tls12_only_server(cert, key),
            "localhost",
        )
        .expect_err("a TLS 1.2 server is refused by default");
        assert_eq!(
            refused,
            rustls::Error::AlertReceived(AlertDescription::ProtocolVersion)
        );

        let explained = explain_failure(&refused).expect("the refusal is explained");
        assert!(explained.contains("TLS 1.2"), "{explained}");
        assert!(explained.contains("post-quantum"), "{explained}");
        assert!(explained.contains("tls.allow_tls12"), "{explained}");

        // The same error as an HTTP client carries it: inside an `io::Error`.
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, refused);
        assert_eq!(explain_failure(&wrapped), Some(explained));
    }

    #[test]
    fn an_error_that_is_not_about_the_tls_version_is_not_explained() {
        let unrelated = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert_eq!(explain_failure(&unrelated), None);
        let other_alert = rustls::Error::AlertReceived(AlertDescription::BadCertificate);
        assert_eq!(explain_failure(&other_alert), None);
    }

    /// What an OpenSSL-based TLS 1.2-only server really answers: `handshake_failure`,
    /// with no reason. The explanation says what is usual, not what is certain.
    #[test]
    fn a_bare_handshake_failure_is_explained_as_usually_the_tls_version() {
        let refused = rustls::Error::AlertReceived(AlertDescription::HandshakeFailure);
        let explained = explain_failure(&refused).expect("the refusal is explained");
        assert!(explained.contains("usual reason"), "{explained}");
        assert!(explained.contains("does not offer TLS 1.3"), "{explained}");
        assert!(explained.contains("tls.allow_tls12"), "{explained}");
        assert!(explained.contains("shares no cipher"), "{explained}");
    }

    #[test]
    fn a_host_the_user_allowed_connects_with_tls12_and_is_noted() {
        let (cert, key) = localhost_identity();
        let config = gated_client_config(&hosts(&["localhost"]), verifier_trusting(cert.clone()));
        let negotiated = try_negotiate(Arc::new(config), tls12_only_server(cert, key), "localhost")
            .expect("an allowed host connects");
        assert_eq!(negotiated.version, ProtocolVersion::TLSv1_2);
        assert_eq!(tls12_hosts_used(), hosts(&["localhost"]));
    }

    /// Allowing one host allows that host. A client that can speak TLS 1.2 to it
    /// still refuses TLS 1.2 from every other server, and says which setting decides.
    #[test]
    fn allowing_one_host_does_not_allow_another() {
        let (cert, key) = localhost_identity();
        let config =
            gated_client_config(&hosts(&["legacy.example"]), verifier_trusting(cert.clone()));
        let refused = try_negotiate(Arc::new(config), tls12_only_server(cert, key), "localhost")
            .expect_err("a host that is not on the list is refused TLS 1.2");
        let explained = explain_failure(&refused).expect("the refusal is explained");
        assert!(explained.contains("localhost"), "{explained}");
        assert!(explained.contains("TLS 1.2"), "{explained}");
        assert!(explained.contains("tls.allow_tls12"), "{explained}");
        assert_eq!(tls12_hosts_used(), Vec::<String>::new());
    }

    /// Being on the list permits TLS 1.2; it does not prefer it. A listed host that
    /// has TLS 1.3 gets TLS 1.3 and the hybrid, and no notice.
    #[test]
    fn an_allowed_host_that_has_tls13_still_gets_tls13_and_the_hybrid() {
        let (cert, key) = localhost_identity();
        let config = gated_client_config(&hosts(&["127.0.0.1"]), verifier_trusting(cert.clone()));
        let both_versions = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("server protocol versions")
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .expect("server certificate"),
        );
        let negotiated = try_negotiate(Arc::new(config), both_versions, "127.0.0.1")
            .expect("the handshake succeeds");
        assert_eq!(negotiated.version, ProtocolVersion::TLSv1_3);
        assert_eq!(negotiated.group, NamedGroup::X25519MLKEM768);
        assert_eq!(tls12_hosts_used(), Vec::<String>::new());
    }

    /// A TLS server on a loopback port that finishes one handshake and hangs up.
    fn handshake_once(config: Arc<ServerConfig>) -> (u16, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = listener.local_addr().expect("local address").port();
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("the probe connects");
            let mut conn = ServerConnection::new(config).expect("server connection");
            while conn.is_handshaking() {
                if conn.complete_io(&mut tcp).is_err() {
                    // Let the client read the alert before the socket closes.
                    let _ = conn.complete_io(&mut tcp);
                    return;
                }
            }
            // Read the client's close, so the socket is not reset under it.
            let _ = conn.complete_io(&mut tcp);
        });
        (port, server)
    }

    /// SPEC R-DOCTOR.14: the probe reports the version and group a real handshake
    /// over a socket settled on, for a server with the hybrid, one without, and a
    /// TLS 1.2-only one.
    #[test]
    fn the_probe_reports_what_a_handshake_settled_on() {
        let timeout = TestTimeouts::get(TimeoutCategory::Handshake);
        let (cert, key) = localhost_identity();
        let classical_only = CryptoProvider {
            kx_groups: vec![aws_lc_rs::kx_group::X25519],
            ..aws_lc_rs::default_provider()
        };
        for (server, version, group, post_quantum, described) in [
            (
                server_config(crypto_provider(), cert.clone(), key.clone_key()),
                ProtocolVersion::TLSv1_3,
                NamedGroup::X25519MLKEM768,
                true,
                "TLS 1.3, X25519MLKEM768",
            ),
            (
                server_config(classical_only, cert.clone(), key.clone_key()),
                ProtocolVersion::TLSv1_3,
                NamedGroup::X25519,
                false,
                "TLS 1.3, X25519",
            ),
            (
                tls12_only_server(cert.clone(), key.clone_key()),
                ProtocolVersion::TLSv1_2,
                NamedGroup::secp384r1,
                false,
                "TLS 1.2, secp384r1",
            ),
        ] {
            let (port, served) = handshake_once(server);
            let negotiated =
                probe_with(verifier_trusting(cert.clone()), "127.0.0.1", port, timeout)
                    .expect("the handshake finishes");
            served.join().expect("the server thread");
            assert_eq!(negotiated.version, version);
            assert_eq!(negotiated.group, Some(group));
            assert_eq!(negotiated.post_quantum(), post_quantum);
            assert_eq!(negotiated.is_tls13(), version == ProtocolVersion::TLSv1_3);
            assert_eq!(negotiated.describe(), described);
        }
    }

    /// A certificate the trust store does not know is a failed probe, with the
    /// reason, and so is a port nothing listens on: the probe never reports a
    /// handshake it did not finish.
    #[test]
    fn the_probe_fails_with_a_reason_and_never_guesses() {
        let timeout = TestTimeouts::get(TimeoutCategory::Handshake);
        let (cert, key) = localhost_identity();
        let (other_cert, _) = localhost_identity();
        let (port, served) = handshake_once(server_config(crypto_provider(), cert, key));
        let refused = probe_with(
            verifier_trusting(other_cert.clone()),
            "127.0.0.1",
            port,
            timeout,
        )
        .expect_err("an untrusted certificate");
        served.join().expect("the server thread");
        assert!(refused.contains("handshake failed"), "{refused}");

        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let closed_port = closed.local_addr().expect("local address").port();
        drop(closed);
        let unreachable = probe_with(
            verifier_trusting(other_cert),
            "127.0.0.1",
            closed_port,
            timeout,
        )
        .expect_err("nothing listens there");
        assert!(unreachable.contains("could not connect"), "{unreachable}");
    }

    #[test]
    fn only_plain_host_names_are_accepted_on_the_tls12_list() {
        assert_eq!(
            normalise_hosts(&hosts(&[
                " Legacy.Example. ",
                "10.0.0.7",
                "https://legacy.example",
                "legacy.example:8443",
                "*.example",
                "legacy.example/path",
                "",
                "legacy.example",
            ])),
            hosts(&["legacy.example", "10.0.0.7"])
        );
    }

    /// What one TLS server on a loopback socket saw: `None` when the handshake failed.
    type ServerSaw = Option<(ProtocolVersion, Option<NamedGroup>)>;

    /// Serve one HTTPS request on a loopback port and answer `ok`.
    fn serve_one_request(config: Arc<ServerConfig>) -> (u16, std::thread::JoinHandle<ServerSaw>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = listener.local_addr().expect("local address").port();
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("the client connects");
            let mut conn = ServerConnection::new(config).expect("server connection");
            while conn.is_handshaking() {
                if conn.complete_io(&mut tcp).is_err() {
                    // Let the client read the alert before the socket closes.
                    let _ = conn.complete_io(&mut tcp);
                    return None;
                }
            }
            let saw = (
                conn.protocol_version().expect("negotiated version"),
                conn.negotiated_key_exchange_group().map(|g| g.name()),
            );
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
            Some(saw)
        });
        (port, server)
    }

    async fn get(client: &reqwest::Client, url: String) -> Result<String, reqwest::Error> {
        tokio::time::timeout(TestTimeouts::get(TimeoutCategory::HttpRequest), async {
            client.get(url).send().await?.text().await
        })
        .await
        .expect("the request finishes in time")
    }

    /// The end the rest of ahma actually uses: a `reqwest` client built the ordinary
    /// way, against a TLS server on a real socket that offers every group `rustls` has.
    /// What the server saw negotiated is the hybrid.
    #[tokio::test]
    async fn a_reqwest_client_negotiates_the_hybrid_group() {
        assert!(install_default());
        let (cert, key) = localhost_identity();
        let (port, server) = serve_one_request(server_config(
            aws_lc_rs::default_provider(),
            cert.clone(),
            key,
        ));
        let client = reqwest::Client::builder()
            .tls_certs_only([reqwest::Certificate::from_der(&cert).expect("certificate")])
            .build()
            .expect("reqwest client");
        let body = get(&client, format!("https://127.0.0.1:{port}/")).await;
        assert_eq!(body.expect("the request succeeds"), "ok");
        assert_eq!(
            server.join().expect("server thread"),
            Some((ProtocolVersion::TLSv1_3, Some(NamedGroup::X25519MLKEM768)))
        );
    }

    /// The failure a person meets: an ordinary `reqwest` client, a server that only
    /// has TLS 1.2. The request fails before anything is sent, and the explanation
    /// names the host and the setting.
    #[tokio::test]
    async fn a_reqwest_client_refuses_a_tls12_only_server_and_the_error_names_the_host() {
        assert!(install_default());
        let (cert, key) = localhost_identity();
        let (port, server) = serve_one_request(tls12_only_server(cert.clone(), key));
        let client = reqwest::Client::builder()
            .tls_certs_only([reqwest::Certificate::from_der(&cert).expect("certificate")])
            .build()
            .expect("reqwest client");
        let refused = get(&client, format!("https://127.0.0.1:{port}/"))
            .await
            .expect_err("a TLS 1.2 server is refused");
        assert_eq!(server.join().expect("server thread"), None);
        assert_eq!(
            crate::http_retry::classify_transport(&refused),
            crate::http_retry::Failure::Permanent,
            "the same server gives the same answer: not worth a retry"
        );

        let explained = explain_failure(&refused).expect("the refusal is explained");
        assert!(explained.contains("127.0.0.1"), "{explained}");
        assert!(explained.contains("TLS 1.2"), "{explained}");
        assert!(
            explained.contains(r#"ahma settings set tls.allow_tls12 '["127.0.0.1"]'"#),
            "{explained}"
        );
    }

    /// The opt-in, end to end: `reqwest` given ahma's gated configuration reaches a
    /// TLS 1.2 server the user allowed.
    #[tokio::test]
    async fn a_reqwest_client_reaches_an_allowed_tls12_server() {
        assert!(install_default());
        let (cert, key) = localhost_identity();
        let (port, server) = serve_one_request(tls12_only_server(cert.clone(), key));
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(gated_client_config(
                &hosts(&["localhost"]),
                verifier_trusting(cert),
            ))
            .resolve("localhost", ([127, 0, 0, 1], port).into())
            .build()
            .expect("reqwest client");
        let body = get(&client, format!("https://localhost:{port}/")).await;
        assert_eq!(body.expect("the request succeeds"), "ok");
        let (version, _) = server.join().expect("server thread").expect("handshake");
        assert_eq!(version, ProtocolVersion::TLSv1_2);
        assert_eq!(tls12_hosts_used(), hosts(&["localhost"]));
    }
}
