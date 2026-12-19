//! The doctor's cryptography section (SPEC R-DOCTOR.14): where this machine stands
//! against the December 2026 advice to move to post-quantum key exchange and away
//! from 256-bit curves. It is silent when there is nothing to say.
//!
//! As everywhere in the doctor, observing the machine ([`CryptoProbe::collect`]) is
//! separate from judging what was observed (`check`), so the judging is tested
//! without `ssh`, `cargo` or a network.

use super::{Finding, FindingId, Level};
use crate::config::AhmaSettings;
use crate::local_tls::LocalKeyKind;
use crate::ssh_sign::{KeyStanding, NEW_KEY_COMMAND, SshKeyKind};
use crate::tls_profile::{self, Negotiated};
use std::path::{Path, PathBuf};

/// The operating systems the toolchain findings tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Platform {
    Macos,
    Windows,
    /// Linux and everything else: where Cargo's own TLS has post-quantum key exchange.
    #[default]
    Other,
}

impl Platform {
    /// The platform this binary was built for.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// One endpoint ahma is configured to use, and what a handshake with it settled on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointProbe {
    /// `host`, or `host:port` when the port is not 443.
    pub endpoint: String,
    /// The handshake's result, or why there was none.
    pub outcome: Result<Negotiated, String>,
}

/// What the cryptography checks look at, as observed on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CryptoProbe {
    pub platform: Platform,
    /// Every public key under `~/.ssh` (`*.pub`), with its type.
    pub ssh_public_keys: Vec<(PathBuf, SshKeyKind)>,
    /// The key-exchange algorithms `ssh` offers, in its order of preference
    /// (`ssh -G`). `None` when `ssh` did not answer.
    pub ssh_kex: Option<Vec<String>>,
    /// Cargo's version, `(major, minor)`. `None` when `cargo` is not installed.
    pub cargo: Option<(u32, u32)>,
    /// rustup's version. `None` when `rustup` is not installed.
    pub rustup: Option<(u32, u32, u32)>,
    /// The key of the certificate ahma's own listener uses, when one is stored.
    pub local_tls_key: Option<LocalKeyKind>,
    /// Handshakes with the endpoints ahma is configured to use. Empty unless the
    /// person asked for the probe (`ahma doctor --tls-probe`): the doctor makes no
    /// network connection on its own.
    pub endpoints: Vec<EndpointProbe>,
}

/// How long one endpoint has to answer the probe.
pub const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The first Cargo whose own downloads use post-quantum key exchange, on the
/// platforms where any does (Rust Foundation, December 2026).
const CARGO_PQ: (u32, u32) = (1, 89);
/// The first rustup that prefers post-quantum key exchange (released 2026-12-14).
const RUSTUP_PQ: (u32, u32, u32) = (1, 29, 4);

/// Whether an SSH key-exchange algorithm is a post-quantum hybrid: ML-KEM or NTRU
/// Prime combined with a classical exchange.
fn kex_is_post_quantum(name: &str) -> bool {
    name.starts_with("mlkem") || name.starts_with("sntrup")
}

/// The `KexAlgorithms` value from `ssh -G` output, in order.
pub fn parse_ssh_kex(ssh_g_output: &str) -> Option<Vec<String>> {
    ssh_g_output.lines().find_map(|line| {
        let (key, value) = line.trim().split_once(char::is_whitespace)?;
        key.eq_ignore_ascii_case("kexalgorithms").then(|| {
            value
                .split(',')
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect()
        })
    })
}

/// The numbers of the first `a.b.c` in `text` after `program ` (`cargo 1.95.0 (…)`).
fn parse_version(text: &str, program: &str) -> Option<(u32, u32, u32)> {
    let rest = text
        .lines()
        .find_map(|l| l.trim().strip_prefix(program)?.strip_prefix(' '))?;
    let mut parts = rest
        .split(|c: char| !c.is_ascii_digit())
        .take(3)
        .map(str::parse::<u32>);
    Some((
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    ))
}

/// Cargo's `(major, minor)` from `cargo --version`.
pub fn parse_cargo_version(text: &str) -> Option<(u32, u32)> {
    parse_version(text, "cargo").map(|(major, minor, _)| (major, minor))
}

/// rustup's version from `rustup --version`.
pub fn parse_rustup_version(text: &str) -> Option<(u32, u32, u32)> {
    parse_version(text, "rustup")
}

/// The standard output of a short local command, or `None` when it could not run.
fn output_of(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Every `*.pub` under `ssh_dir` that holds a public key, with the key's type.
fn ssh_public_keys(ssh_dir: &Path) -> Vec<(PathBuf, SshKeyKind)> {
    let mut keys: Vec<(PathBuf, SshKeyKind)> = std::fs::read_dir(ssh_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "pub"))
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            let kind = SshKeyKind::of_public_key_line(text.lines().next()?)?;
            Some((p, kind))
        })
        .collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    keys
}

impl CryptoProbe {
    /// Observe the real machine: three short local commands and the files under
    /// `~/.ssh` and ahma's own TLS directory. No network.
    pub fn collect(home: Option<&Path>) -> Self {
        let tls = crate::local_tls::LocalTlsConfig::from_env();
        Self {
            platform: Platform::current(),
            ssh_public_keys: home
                .map(|h| ssh_public_keys(&h.join(".ssh")))
                .unwrap_or_default(),
            // A name that resolves nowhere: `ssh -G` connects to nothing, and the
            // answer is what `Host *` and the built-in defaults give every host.
            ssh_kex: output_of("ssh", &["-G", "ahma-doctor.invalid"])
                .as_deref()
                .and_then(parse_ssh_kex),
            cargo: output_of("cargo", &["--version"])
                .as_deref()
                .and_then(parse_cargo_version),
            rustup: output_of("rustup", &["--version"])
                .as_deref()
                .and_then(parse_rustup_version),
            local_tls_key: std::fs::read(tls.key_path())
                .ok()
                .map(|der| crate::local_tls::key_kind(&der)),
            endpoints: Vec::new(),
        }
    }
}

/// The endpoints ahma is configured to use over HTTPS, as `(host, port)`: where it
/// looks for updates, and every model provider in `providers` with an `https` URL.
/// Nothing here comes from an argument, so the probe cannot be pointed at a host
/// the person did not already configure.
pub fn configured_endpoints(provider_urls: &[String]) -> Vec<(String, u16)> {
    let mut endpoints = vec![
        ("github.com".to_string(), 443),
        ("api.github.com".to_string(), 443),
    ];
    for raw in provider_urls {
        let Ok(url) = url::Url::parse(raw) else {
            continue;
        };
        if url.scheme() != "https" {
            continue;
        }
        if let Some(host) = url.host_str() {
            let endpoint = (
                host.trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_string(),
                url.port().unwrap_or(443),
            );
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
    }
    endpoints
}

/// Shake hands with each of `endpoints` and report what was settled on. Nothing is
/// sent after the handshake.
pub fn probe_endpoints(
    endpoints: &[(String, u16)],
    timeout: std::time::Duration,
) -> Vec<EndpointProbe> {
    endpoints
        .iter()
        .map(|(host, port)| EndpointProbe {
            endpoint: if *port == 443 {
                host.clone()
            } else {
                format!("{host}:{port}")
            },
            outcome: tls_profile::probe_endpoint(host, *port, timeout),
        })
        .collect()
}

/// Judge what was observed. Every finding says why it matters in one line and names
/// the one command, or says there is nothing to do.
pub(super) fn check(probe: &CryptoProbe, settings: &AhmaSettings, out: &mut Vec<Finding>) {
    check_tls12_hosts(settings, out);
    check_ssh_kex(probe.ssh_kex.as_deref(), out);
    check_ssh_keys(&probe.ssh_public_keys, out);
    check_toolchain(probe, out);
    check_local_tls(probe.local_tls_key, out);
    check_endpoints(&probe.endpoints, out);
}

fn check_tls12_hosts(settings: &AhmaSettings, out: &mut Vec<Finding>) {
    let hosts = &settings.tls.allow_tls12;
    if hosts.is_empty() {
        return;
    }
    out.push(Finding {
        level: Level::Warn,
        id: FindingId::CryptoTls12Hosts,
        title: format!("TLS 1.2 is allowed for {} host(s)", hosts.len()),
        detail: format!(
            "{} — TLS 1.2 has no post-quantum key exchange, so what ahma sends there can be \
             recorded now and read later. When a host gains TLS 1.3, take it off the list: \
             `ahma settings set {} '[]'` clears it.",
            hosts.join(", "),
            tls_profile::ALLOW_TLS12_KEY
        ),
        fix: None,
    });
}

fn check_ssh_kex(kex: Option<&[String]>, out: &mut Vec<Finding>) {
    let Some(kex) = kex else { return };
    let Some(first) = kex.first() else { return };
    if kex_is_post_quantum(first) {
        return;
    }
    let post_quantum: Vec<&str> = kex
        .iter()
        .map(String::as_str)
        .filter(|a| kex_is_post_quantum(a))
        // The `@openssh.com` spellings are aliases of the plain names.
        .filter(|a| !a.contains('@'))
        .collect();
    let (title, detail) = if post_quantum.is_empty() {
        (
            "ssh has no post-quantum key exchange".to_string(),
            "git over SSH can be recorded now and read later. Update OpenSSH to 9.0 or later \
             (`ssh -V` shows yours), or remove a `KexAlgorithms` line in ~/.ssh/config that \
             leaves them out."
                .to_string(),
        )
    } else {
        (
            format!("ssh prefers a classical key exchange (`{first}`)"),
            format!(
                "ssh uses the first algorithm on its list that the server also has, so git \
                 over SSH is not post-quantum even with a server that offers it (GitHub \
                 does), and can be recorded now and read later. Put the post-quantum ones \
                 first, in ~/.ssh/config:\n\n    Host *\n      KexAlgorithms ^{}",
                post_quantum.join(",")
            ),
        )
    };
    out.push(Finding {
        level: Level::Warn,
        id: FindingId::CryptoSshKex,
        title,
        detail,
        fix: None,
    });
}

fn check_ssh_keys(keys: &[(PathBuf, SshKeyKind)], out: &mut Vec<Finding>) {
    let named = |standing: KeyStanding| -> Vec<String> {
        keys.iter()
            .filter(|(_, kind)| kind.standing() == standing)
            .map(|(path, kind)| format!("{} ({})", path.display(), kind.label()))
            .collect()
    };
    let replace = named(KeyStanding::Replace);
    let watch = named(KeyStanding::Watch);
    if !replace.is_empty() {
        out.push(Finding {
            level: Level::Warn,
            id: FindingId::CryptoSshKeys,
            title: format!("{} SSH key(s) of a type to replace", replace.len()),
            detail: format!(
                "{} — the NSA lists P-256 and RSA under {} bits for replacement. They still \
                 work. `{NEW_KEY_COMMAND}` makes a stronger key that ahma's SSH key broker \
                 signs with; add its `.pub` to your git host before removing the old one.",
                replace.join(", "),
                crate::ssh_sign::RSA_MIN_BITS
            ),
            fix: None,
        });
    }
    if !watch.is_empty() {
        out.push(Finding {
            level: Level::Info,
            id: FindingId::CryptoSshKeys,
            title: format!("{} Ed25519 SSH key(s): nothing to do yet", watch.len()),
            detail: format!(
                "{} — the NSA lists Ed25519 for replacement and no break is public. It stays \
                 supported and ahma keeps watching; for a new key, `{NEW_KEY_COMMAND}`.",
                watch.join(", ")
            ),
            fix: None,
        });
    }
}

fn check_toolchain(probe: &CryptoProbe, out: &mut Vec<Finding>) {
    let mut lines = Vec::new();
    let mut level = Level::Info;
    if let Some((major, minor)) = probe.cargo {
        match probe.platform {
            Platform::Macos | Platform::Windows => lines.push(format!(
                "Cargo {major}.{minor}: no Cargo has post-quantum key exchange on {} yet \
                 (cargo issue {}). Nothing to do until one does; `rustup update` gets it then.",
                if probe.platform == Platform::Macos {
                    "macOS"
                } else {
                    "Windows"
                },
                if probe.platform == Platform::Macos {
                    "#17864"
                } else {
                    "#17857"
                },
            )),
            Platform::Other if (major, minor) < CARGO_PQ => {
                level = Level::Warn;
                lines.push(format!(
                    "Cargo {major}.{minor} is older than {}.{}, the first with post-quantum \
                     key exchange: `rustup update stable`.",
                    CARGO_PQ.0, CARGO_PQ.1
                ));
            }
            Platform::Other => {}
        }
    }
    if let Some(version) = probe.rustup
        && version < RUSTUP_PQ
    {
        level = Level::Warn;
        lines.push(format!(
            "rustup {}.{}.{} does not prefer post-quantum key exchange; {}.{}.{} is the first \
             that does: `rustup self update`.",
            version.0, version.1, version.2, RUSTUP_PQ.0, RUSTUP_PQ.1, RUSTUP_PQ.2
        ));
    }
    if lines.is_empty() {
        return;
    }
    out.push(Finding {
        level,
        id: FindingId::CryptoToolchain,
        title: "The Rust toolchain's downloads are not post-quantum yet".into(),
        detail: format!(
            "{}\n\nA recorded connection cannot change what was downloaded; what it could later \
             reveal is what was sent, such as a registry token.",
            lines.join("\n")
        ),
        fix: None,
    });
}

fn check_local_tls(key: Option<LocalKeyKind>, out: &mut Vec<Finding>) {
    let Some(key) = key else { return };
    let Some(advice) = key.advice() else { return };
    out.push(Finding {
        level: Level::Info,
        id: FindingId::CryptoLocalTls,
        title: format!("ahma's local TLS certificate has an {} key", key.label()),
        detail: advice.to_string(),
        fix: None,
    });
}

fn check_endpoints(endpoints: &[EndpointProbe], out: &mut Vec<Finding>) {
    if endpoints.is_empty() {
        return;
    }
    let mut level = Level::Ok;
    let mut lines = Vec::new();
    let mut post_quantum = 0;
    for probe in endpoints {
        let (line_level, what) = match &probe.outcome {
            Ok(n) if !n.is_tls13() => (
                Level::Warn,
                format!(
                    "{}: no post-quantum key exchange. ahma refuses this host unless it is \
                     on `{}`",
                    n.describe(),
                    tls_profile::ALLOW_TLS12_KEY
                ),
            ),
            Ok(n) if n.post_quantum() => {
                post_quantum += 1;
                (Level::Ok, format!("{}: post-quantum hybrid", n.describe()))
            }
            Ok(n) => (
                Level::Info,
                format!(
                    "{}: classical. The server offers no post-quantum group; nothing to \
                     change on this machine",
                    n.describe()
                ),
            ),
            Err(why) => (Level::Warn, format!("no handshake: {why}")),
        };
        level = level.max(line_level);
        lines.push(format!("{}: {what}.", probe.endpoint));
    }
    out.push(Finding {
        level,
        id: FindingId::CryptoEndpoints,
        title: format!(
            "{post_quantum} of {} endpoint(s) ahma uses negotiate post-quantum key exchange",
            endpoints.len()
        ),
        detail: lines.join("\n"),
        fix: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{NamedGroup, ProtocolVersion};

    fn kex(names: &[&str]) -> Option<Vec<String>> {
        Some(names.iter().map(|s| s.to_string()).collect())
    }

    fn findings(probe: &CryptoProbe, settings: &AhmaSettings) -> Vec<Finding> {
        let mut out = Vec::new();
        check(probe, settings, &mut out);
        out
    }

    fn only(out: &[Finding], id: FindingId) -> &Finding {
        let hits: Vec<&Finding> = out.iter().filter(|f| f.id == id).collect();
        assert_eq!(hits.len(), 1, "{out:?}");
        hits[0]
    }

    /// SPEC R-DOCTOR.14: nothing to say is said with no finding at all.
    #[test]
    fn a_machine_in_good_standing_gets_no_cryptography_finding() {
        let probe = CryptoProbe {
            platform: Platform::Other,
            ssh_public_keys: vec![
                ("/h/.ssh/id_ecdsa.pub".into(), SshKeyKind::EcdsaP384),
                ("/h/.ssh/id_rsa.pub".into(), SshKeyKind::Rsa { bits: 4096 }),
                ("/h/.ssh/id_sk.pub".into(), SshKeyKind::Other),
            ],
            ssh_kex: kex(&["mlkem768x25519-sha256", "curve25519-sha256"]),
            cargo: Some((1, 95)),
            rustup: Some((1, 29, 4)),
            local_tls_key: Some(LocalKeyKind::EcdsaP384),
            endpoints: Vec::new(),
        };
        assert_eq!(findings(&probe, &AhmaSettings::default()), Vec::new());
        assert_eq!(
            findings(&CryptoProbe::default(), &AhmaSettings::default()),
            Vec::new(),
            "and a machine with none of the tools gets none either"
        );
    }

    #[test]
    fn ssh_g_output_gives_the_key_exchange_order() {
        let text = "user me\nhostname x\nKexAlgorithms ecdh-sha2-nistp256,mlkem768x25519-sha256, \
                    sntrup761x25519-sha512\nciphers aes256-gcm@openssh.com\n";
        assert_eq!(
            parse_ssh_kex(text),
            kex(&[
                "ecdh-sha2-nistp256",
                "mlkem768x25519-sha256",
                "sntrup761x25519-sha512"
            ])
        );
        assert_eq!(parse_ssh_kex("user me\n"), None);
    }

    /// Measured on macOS 27 with OpenSSH 10.6: the built-in order puts
    /// `ecdh-sha2-nistp256` first, and GitHub then negotiates it.
    #[test]
    fn a_classical_key_exchange_ahead_of_a_post_quantum_one_is_a_warning_with_the_line_to_add() {
        let probe = CryptoProbe {
            ssh_kex: kex(&[
                "ecdh-sha2-nistp256",
                "mlkem768x25519-sha256",
                "sntrup761x25519-sha512",
                "sntrup761x25519-sha512@openssh.com",
                "curve25519-sha256",
            ]),
            ..Default::default()
        };
        let out = findings(&probe, &AhmaSettings::default());
        let f = only(&out, FindingId::CryptoSshKex);
        assert_eq!(f.level, Level::Warn);
        assert!(f.title.contains("ecdh-sha2-nistp256"), "{}", f.title);
        assert!(
            f.detail.contains(
                "Host *\n      KexAlgorithms ^mlkem768x25519-sha256,sntrup761x25519-sha512"
            ),
            "{}",
            f.detail
        );
        assert!(!f.detail.contains("@openssh.com"), "{}", f.detail);
    }

    #[test]
    fn an_ssh_with_no_post_quantum_key_exchange_is_told_to_update() {
        let probe = CryptoProbe {
            ssh_kex: kex(&["curve25519-sha256", "ecdh-sha2-nistp256"]),
            ..Default::default()
        };
        let out = findings(&probe, &AhmaSettings::default());
        let f = only(&out, FindingId::CryptoSshKex);
        assert_eq!(f.level, Level::Warn);
        assert!(f.detail.contains("OpenSSH to 9.0"), "{}", f.detail);
    }

    #[test]
    fn weak_keys_are_a_warning_and_ed25519_keys_a_note() {
        let probe = CryptoProbe {
            ssh_public_keys: vec![
                ("/h/.ssh/id_ecdsa.pub".into(), SshKeyKind::EcdsaP256),
                ("/h/.ssh/id_rsa.pub".into(), SshKeyKind::Rsa { bits: 2048 }),
                ("/h/.ssh/id_ed25519.pub".into(), SshKeyKind::Ed25519),
                ("/h/.ssh/good.pub".into(), SshKeyKind::EcdsaP384),
            ],
            ..Default::default()
        };
        let out = findings(&probe, &AhmaSettings::default());
        let keys: Vec<&Finding> = out
            .iter()
            .filter(|f| f.id == FindingId::CryptoSshKeys)
            .collect();
        assert_eq!(keys.len(), 2, "{out:?}");
        let warn = keys.iter().find(|f| f.level == Level::Warn).expect("warn");
        assert!(
            warn.detail.contains("/h/.ssh/id_ecdsa.pub (ECDSA P-256)")
                && warn.detail.contains("/h/.ssh/id_rsa.pub (2048-bit RSA)")
                && warn.detail.contains("ssh-keygen -t ecdsa -b 384"),
            "{}",
            warn.detail
        );
        assert!(!warn.detail.contains("good.pub"), "{}", warn.detail);
        let note = keys.iter().find(|f| f.level == Level::Info).expect("info");
        assert!(
            note.detail.contains("/h/.ssh/id_ed25519.pub") && note.detail.contains("no break"),
            "{}",
            note.detail
        );
    }

    #[test]
    fn hosts_allowed_tls12_are_listed_with_the_command_that_clears_them() {
        let mut settings = AhmaSettings::default();
        settings.tls.allow_tls12 = vec!["legacy.example".into(), "10.0.0.7".into()];
        let out = findings(&CryptoProbe::default(), &settings);
        let f = only(&out, FindingId::CryptoTls12Hosts);
        assert_eq!(f.level, Level::Warn);
        assert!(f.title.contains('2'), "{}", f.title);
        assert!(
            f.detail.contains("legacy.example, 10.0.0.7")
                && f.detail.contains("ahma settings set tls.allow_tls12 '[]'"),
            "{}",
            f.detail
        );
    }

    #[test]
    fn version_lines_are_read() {
        assert_eq!(
            parse_cargo_version("cargo 1.95.0 (f2d3ce0bd 2026-03-21)\n"),
            Some((1, 95))
        );
        assert_eq!(
            parse_cargo_version("cargo 1.89.0-nightly (abc 2025-06-01)"),
            Some((1, 89))
        );
        assert_eq!(
            parse_rustup_version(
                "rustup 1.29.3 (edbc831ce 2026-11-02)\ninfo: This is the version for the rustup \
                 toolchain manager\n"
            ),
            Some((1, 29, 3))
        );
        assert_eq!(parse_cargo_version("rustc 1.95.0"), None);
        assert_eq!(parse_rustup_version(""), None);
    }

    #[test]
    fn the_toolchain_finding_follows_the_platform_and_the_versions() {
        let toolchain = |platform, cargo, rustup| {
            let probe = CryptoProbe {
                platform,
                cargo,
                rustup,
                ..Default::default()
            };
            findings(&probe, &AhmaSettings::default())
        };
        // macOS and Windows: no Cargo has it, so there is nothing to run.
        for (platform, issue) in [(Platform::Macos, "#17864"), (Platform::Windows, "#17857")] {
            let out = toolchain(platform, Some((1, 95)), Some((1, 29, 4)));
            let f = only(&out, FindingId::CryptoToolchain);
            assert_eq!(f.level, Level::Info);
            assert!(
                f.detail.contains(issue) && f.detail.contains("Nothing to do"),
                "{}",
                f.detail
            );
        }
        // Elsewhere an old Cargo is one command away from it.
        let out = toolchain(Platform::Other, Some((1, 88)), None);
        let f = only(&out, FindingId::CryptoToolchain);
        assert_eq!(f.level, Level::Warn);
        assert!(f.detail.contains("rustup update stable"), "{}", f.detail);
        // An old rustup is one command away from it on every platform: 1.29.4 is
        // released, so the finding names the command and promises nothing.
        let out = toolchain(Platform::Other, Some((1, 95)), Some((1, 29, 3)));
        let f = only(&out, FindingId::CryptoToolchain);
        assert_eq!(f.level, Level::Warn);
        assert!(
            f.detail.contains("rustup 1.29.3") && f.detail.contains("`rustup self update`"),
            "{}",
            f.detail
        );
        assert!(
            !f.detail.contains("planned") && !f.detail.contains("once it is out"),
            "{}",
            f.detail
        );
        // On macOS the same rustup is a warning beside the Cargo line that has no fix.
        let out = toolchain(Platform::Macos, Some((1, 95)), Some((1, 29, 3)));
        let f = only(&out, FindingId::CryptoToolchain);
        assert_eq!(f.level, Level::Warn);
        assert!(
            f.detail.contains("Nothing to do") && f.detail.contains("`rustup self update`"),
            "{}",
            f.detail
        );
        assert_eq!(
            toolchain(Platform::Other, Some((1, 89)), Some((1, 30, 0))),
            Vec::new()
        );
    }

    #[test]
    fn a_p256_local_certificate_is_a_note_with_what_replaces_it() {
        let probe = CryptoProbe {
            local_tls_key: Some(LocalKeyKind::EcdsaP256),
            ..Default::default()
        };
        let out = findings(&probe, &AhmaSettings::default());
        let f = only(&out, FindingId::CryptoLocalTls);
        assert_eq!(f.level, Level::Info);
        assert!(f.detail.contains("ahma tls rotate"), "{}", f.detail);
    }

    #[test]
    fn the_endpoints_ahma_uses_come_from_its_configuration_only() {
        let urls = [
            "https://api.anthropic.com/v1".to_string(),
            "http://localhost:11434/v1".to_string(),
            "https://llm.example:8443/v1".to_string(),
            "https://api.anthropic.com/other".to_string(),
            "not a url".to_string(),
        ];
        assert_eq!(
            configured_endpoints(&urls),
            vec![
                ("github.com".to_string(), 443),
                ("api.github.com".to_string(), 443),
                ("api.anthropic.com".to_string(), 443),
                ("llm.example".to_string(), 8443),
            ]
        );
    }

    #[test]
    fn each_probed_endpoint_gets_one_line_and_the_worst_sets_the_level() {
        let negotiated = |version, group| Negotiated {
            version,
            group: Some(group),
        };
        let hybrid = EndpointProbe {
            endpoint: "api.anthropic.com".into(),
            outcome: Ok(negotiated(
                ProtocolVersion::TLSv1_3,
                NamedGroup::X25519MLKEM768,
            )),
        };
        let classical = EndpointProbe {
            endpoint: "api.github.com".into(),
            outcome: Ok(negotiated(ProtocolVersion::TLSv1_3, NamedGroup::X25519)),
        };
        let old = EndpointProbe {
            endpoint: "legacy.example:8443".into(),
            outcome: Ok(negotiated(ProtocolVersion::TLSv1_2, NamedGroup::secp256r1)),
        };
        let down = EndpointProbe {
            endpoint: "gone.example".into(),
            outcome: Err("connection refused".into()),
        };

        let probe = |endpoints: Vec<EndpointProbe>| CryptoProbe {
            endpoints,
            ..Default::default()
        };
        let out = findings(&probe(vec![hybrid.clone()]), &AhmaSettings::default());
        let f = only(&out, FindingId::CryptoEndpoints);
        assert_eq!(f.level, Level::Ok);
        assert!(f.title.starts_with("1 of 1"), "{}", f.title);
        assert!(
            f.detail
                .contains("api.anthropic.com: TLS 1.3, X25519MLKEM768: post-quantum hybrid."),
            "{}",
            f.detail
        );

        let out = findings(
            &probe(vec![hybrid.clone(), classical.clone()]),
            &AhmaSettings::default(),
        );
        let f = only(&out, FindingId::CryptoEndpoints);
        assert_eq!(f.level, Level::Info);
        assert!(f.title.starts_with("1 of 2"), "{}", f.title);
        assert!(
            f.detail
                .contains("api.github.com: TLS 1.3, X25519: classical."),
            "{}",
            f.detail
        );

        let out = findings(
            &probe(vec![hybrid, classical, old, down]),
            &AhmaSettings::default(),
        );
        let f = only(&out, FindingId::CryptoEndpoints);
        assert_eq!(f.level, Level::Warn);
        assert_eq!(f.detail.lines().count(), 4, "{}", f.detail);
        assert!(
            f.detail.contains("legacy.example:8443: TLS 1.2")
                && f.detail.contains("tls.allow_tls12")
                && f.detail
                    .contains("gone.example: no handshake: connection refused."),
            "{}",
            f.detail
        );
    }

    /// The probe reads public keys only, and reads their type from the key itself.
    #[test]
    fn public_keys_under_the_ssh_folder_are_found_with_their_types() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(
            ssh.join("id_ed25519.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHSgky+gJ3+bnUf/OSAtpCqUUMVIXgsLH65MRi/7XnzQ me\n",
        )
        .unwrap();
        std::fs::write(ssh.join("notes.pub"), "not a key\n").unwrap();
        std::fs::write(ssh.join("id_ed25519"), "a private key is never read").unwrap();
        assert_eq!(
            ssh_public_keys(&ssh),
            vec![(ssh.join("id_ed25519.pub"), SshKeyKind::Ed25519)]
        );
        assert_eq!(ssh_public_keys(&dir.path().join("absent")), Vec::new());
    }
}
