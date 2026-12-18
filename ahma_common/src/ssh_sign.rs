//! Grants that let the SSH key broker sign (SPEC R-CRED.3).
//!
//! A grant names a key (its `SHA256:` fingerprint), what it may sign for — a
//! server, by the fingerprint of the host key the server proved it holds, or
//! an `ssh-keygen -Y` namespace — and the workspace whose commands may ask.
//! The `always` and lease tiers live in `[[sandbox.ssh_sign]]` in the settings
//! file, written only by ahma's control plane and audited; the `session` tier
//! is one owner-only file per grant under `runtime_dir()/ssh-sign/`, bound to
//! the process whose life it lasts, like a session scope grant
//! ([`crate::session_grants`]).
//!
//! [`host_signs_key_file`] says which key files the broker signs with itself,
//! so `ahma doctor` knows which keys need the human's agent (SPEC R-DOCTOR.6).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::grant::GrantedBy;

/// A destination prefix for a server, by host key fingerprint.
pub const HOST_PREFIX: &str = "host:";
/// A destination prefix for an `ssh-keygen -Y sign` namespace.
pub const SSHSIG_PREFIX: &str = "sshsig:";

/// One grant to sign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshSignGrant {
    /// The key, `SHA256:…` as `ssh-keygen -l` prints it.
    pub key: String,
    /// What it may sign for: `host:SHA256:…` (a server's host key) or
    /// `sshsig:<namespace>`.
    pub destination: String,
    /// What the human read when they approved: the server's names, or the
    /// namespace. Shown in listings; never matched on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// The workspace whose commands may use it.
    pub workspace: PathBuf,
    /// Unix seconds when it was approved.
    #[serde(default)]
    pub granted_at: u64,
    /// When it lapses (a lease), Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// Who made it, stored as the text it always was (`"harness dialog"`,
    /// `"tui"`, `"cli"`).
    #[serde(default, skip_serializing_if = "GrantedBy::is_unmarked")]
    pub granted_by: GrantedBy,
    /// For the session tier, the process whose life bounds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
}

impl SshSignGrant {
    /// Whether this grant lets `key` sign for `destination` in a command
    /// working in `workspace` at `now`.
    pub fn covers(&self, key: &str, destination: &str, workspace: &Path, now: u64) -> bool {
        self.key == key
            && self.destination == destination
            && workspace.starts_with(&self.workspace)
            && self.expires_at.is_none_or(|t| now < t)
    }
}

/// The directory session-tier grants live in: `runtime_dir()/ssh-sign`.
pub fn session_dir() -> Option<PathBuf> {
    Some(crate::hub::runtime_dir()?.join("ssh-sign"))
}

/// Record a session-tier grant under `dir`. One file per (owner, key,
/// destination, workspace): approving it again replaces it.
pub fn record_session(dir: &Path, grant: &SshSignGrant) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let key = format!(
        "{}\0{}\0{}",
        grant.key,
        grant.destination,
        grant.workspace.display()
    );
    let file = dir.join(format!(
        "{}-{}.json",
        grant.owner_pid.unwrap_or(0),
        &crate::digest::sha256_hex(key.as_bytes())[..16]
    ));
    crate::fs_atomic::write(&file, serde_json::to_vec_pretty(grant)?)
        .with_context(|| format!("write {}", file.display()))?;
    Ok(file)
}

/// Every session-tier grant under `dir` still in force: its owner alive and
/// younger than [`crate::session_grants::MAX_AGE_SECS`]. Others are removed.
pub fn active_sessions(dir: &Path, now: u64, pid_alive: &dyn Fn(u32) -> bool) -> Vec<SshSignGrant> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let grant = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<SshSignGrant>(&raw).ok());
        let live = grant.as_ref().is_some_and(|g| {
            now.saturating_sub(g.granted_at) <= crate::session_grants::MAX_AGE_SECS
                && g.owner_pid.is_some_and(pid_alive)
        });
        match grant {
            Some(g) if live => out.push(g),
            _ => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    out
}

/// Save an `always` or lease grant to the settings file, and audit it.
pub fn persist(
    settings_file: &Path,
    grant: SshSignGrant,
    surface: &crate::approver::ApproverSurface,
) -> Result<()> {
    let _settings_lock = crate::config::lock_settings_for_write(settings_file)?;
    let mut settings = crate::config::AhmaSettings::load_from_result(settings_file)
        .map_err(|e| anyhow::anyhow!(e))
        .with_context(|| {
            format!(
                "refusing to overwrite unparseable {}",
                settings_file.display()
            )
        })?;
    let tier = crate::permissions::GrantTier::for_expiry(grant.expires_at);
    let subject = format!("{} for {}", grant.key, grant.destination);
    let list = &mut settings.sandbox.ssh_sign;
    list.retain(|g| {
        !(g.key == grant.key
            && g.destination == grant.destination
            && g.workspace == grant.workspace)
    });
    list.push(grant);
    settings
        .save_to(settings_file)
        .with_context(|| format!("failed to write {}", settings_file.display()))?;
    crate::permissions::append_audit(
        &crate::permissions::AuditEntry::new(
            crate::config::fmt_utc_datetime(crate::session_grants::now_secs()),
            crate::permissions::AuditAction::Grant,
            crate::permissions::GrantKind::SshSign,
            subject,
            tier,
        )
        .with_surface(surface),
    );
    Ok(())
}

/// Whether any grant in `grants` lets `key` sign for `destination` from
/// `workspace` at `now`.
pub fn allowed(
    grants: &[SshSignGrant],
    key: &str,
    destination: &str,
    workspace: &Path,
    now: u64,
) -> bool {
    grants
        .iter()
        .any(|g| g.covers(key, destination, workspace, now))
}

/// Whether the broker signs with the private key file `text` on the host
/// itself: an unencrypted ed25519 or ECDSA P-384 `openssh-key-v1` key (SPEC
/// R-CRED.8, R-CRED.12). Any other key — passphrase-protected, RSA, ECDSA
/// P-256 or P-521, a security key — is used only through the human's own agent. Only the header is read, so `ahma doctor`
/// can tell which keys need `ssh-add` without parsing a secret;
/// `ahma_mcp`'s `ssh_agent::keys::parse_private_key` is what signs, and a test
/// there holds the two to the same answer.
pub fn host_signs_key_file(text: &str) -> bool {
    let body: String = text
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "-----BEGIN OPENSSH PRIVATE KEY-----")
        .skip(1)
        .take_while(|l| *l != "-----END OPENSSH PRIVATE KEY-----")
        .collect();
    let header = || -> Option<bool> {
        let raw = decode_base64(&body)?;
        let mut rest = raw.strip_prefix(b"openssh-key-v1\0")?;
        let cipher = take_u32_prefixed(&mut rest)?;
        let kdf = take_u32_prefixed(&mut rest)?;
        let _kdf_options = take_u32_prefixed(&mut rest)?;
        if cipher != b"none" || kdf != b"none" {
            return Some(false);
        }
        let key_count = rest.get(..4)?;
        rest = &rest[4..];
        let mut public_blob = take_u32_prefixed(&mut rest)?;
        let kind = take_u32_prefixed(&mut public_blob)?;
        Some(
            key_count == 1u32.to_be_bytes()
                && (kind == b"ssh-ed25519" || kind == b"ecdsa-sha2-nistp384"),
        )
    };
    header().unwrap_or(false)
}

/// The smallest RSA modulus, in bits, that gets no remark: what CNSA 1.0 set
/// and current guidance still accepts until RSA is retired (SPEC R-CRED.12).
pub const RSA_MIN_BITS: u32 = 3072;

/// The command that makes the key type ahma advises: ECDSA P-384, which every
/// OpenSSH since 5.7 has, which the broker signs with from a key file, and
/// which the NSA does not list for replacement.
pub const NEW_KEY_COMMAND: &str = "ssh-keygen -t ecdsa -b 384";

/// The type of an SSH key, as far as what the human is told about its strength
/// goes (SPEC R-CRED.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshKeyKind {
    /// `ssh-ed25519`.
    Ed25519,
    /// `ecdsa-sha2-nistp256`.
    EcdsaP256,
    /// `ecdsa-sha2-nistp384`.
    EcdsaP384,
    /// `ssh-rsa`, with the size of its modulus.
    Rsa {
        /// Modulus size in bits.
        bits: u32,
    },
    /// Anything else, security keys (`sk-*`) included: advice to replace one
    /// is advice to buy hardware, so nothing is said.
    Other,
}

/// Where a key type stands against current advice (SPEC R-CRED.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStanding {
    /// Nothing to say.
    Fine,
    /// Listed for replacement with no public break: supported, and watched.
    Watch,
    /// Listed for replacement, and a stronger key costs one command.
    Replace,
}

impl SshKeyKind {
    /// The kind of the key on an `authorized_keys`-style line (`type base64
    /// [comment]`), as a `.pub` file holds it. `None` when the line is not one.
    pub fn of_public_key_line(line: &str) -> Option<Self> {
        let mut parts = line.split_whitespace();
        let kind = parts.next()?;
        let blob = decode_base64(parts.next()?)?;
        let mut rest = blob.as_slice();
        (take_u32_prefixed(&mut rest)? == kind.as_bytes()).then(|| Self::of_public_blob(&blob))
    }

    /// The name a person reads: `ECDSA P-256`, `2048-bit RSA`.
    pub fn label(&self) -> String {
        match self {
            Self::Ed25519 => "Ed25519".to_string(),
            Self::EcdsaP256 => "ECDSA P-256".to_string(),
            Self::EcdsaP384 => "ECDSA P-384".to_string(),
            Self::Rsa { bits } => format!("{bits}-bit RSA"),
            Self::Other => "another type".to_string(),
        }
    }

    /// Where this key type stands.
    pub fn standing(&self) -> KeyStanding {
        match self {
            Self::EcdsaP256 => KeyStanding::Replace,
            Self::Rsa { bits } if *bits < RSA_MIN_BITS => KeyStanding::Replace,
            Self::Ed25519 => KeyStanding::Watch,
            Self::EcdsaP384 | Self::Rsa { .. } | Self::Other => KeyStanding::Fine,
        }
    }

    /// The kind of the key in the public key blob `blob`.
    pub fn of_public_blob(blob: &[u8]) -> Self {
        let mut rest = blob;
        match take_u32_prefixed(&mut rest) {
            Some(b"ssh-ed25519") => Self::Ed25519,
            Some(b"ecdsa-sha2-nistp256") => Self::EcdsaP256,
            Some(b"ecdsa-sha2-nistp384") => Self::EcdsaP384,
            Some(b"ssh-rsa") => {
                let modulus = take_u32_prefixed(&mut rest)
                    .and_then(|_exponent| take_u32_prefixed(&mut rest))
                    .map(|n| &n[n.iter().position(|b| *b != 0).unwrap_or(n.len())..]);
                match modulus {
                    Some([top, more @ ..]) => Self::Rsa {
                        bits: (more.len() as u32) * 8 + (8 - top.leading_zeros()),
                    },
                    _ => Self::Other,
                }
            }
            _ => Self::Other,
        }
    }

    /// One line for the human who is about to allow this key, when there is
    /// something to say (SPEC R-CRED.12): a P-256 or short RSA key every time,
    /// and an Ed25519 key only at its first consent (`first_consent`: no grant
    /// names the key yet). A key that needs no remark gets none.
    pub fn consent_note(&self, first_consent: bool) -> Option<String> {
        match self {
            Self::EcdsaP256 => Some(format!(
                "This key is ECDSA P-256, a size the NSA now lists for replacement; it still \
                 works, and `{NEW_KEY_COMMAND}` makes a stronger one."
            )),
            Self::Rsa { bits } if *bits < RSA_MIN_BITS => Some(format!(
                "This key is {bits}-bit RSA, shorter than the {RSA_MIN_BITS} bits now advised; \
                 it still works, and `{NEW_KEY_COMMAND}` makes a stronger one."
            )),
            Self::Ed25519 if first_consent => Some(
                "This key is Ed25519, a type the NSA now lists for replacement; no break is \
                 public, it stays supported, and ahma keeps watching."
                    .to_string(),
            ),
            _ => None,
        }
    }
}

/// One SSH wire `string` (a big-endian `u32` length, then that many bytes),
/// taken off the front of `rest`.
fn take_u32_prefixed<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    let value = rest.get(4..4usize.checked_add(len)?)?;
    *rest = &rest[4 + len..];
    Some(value)
}

/// Standard base64 with optional trailing padding: just enough to read a
/// key file's header, without a dependency `ahma_common` does not otherwise need.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod key_file_tests {
    //! Keys made with `ssh-keygen` for these tests (the same fixtures as
    //! `ahma_mcp`'s `ssh_agent::keys`). They protect nothing.
    use super::*;

    const PLAIN_ED25519: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACB0oJMvoCd/m51H/zkgLaQqlFDFSF4LCx+uTEYv+1580AAAAJBHctMAR3LT
AAAAAAtzc2gtZWQyNTUxOQAAACB0oJMvoCd/m51H/zkgLaQqlFDFSF4LCx+uTEYv+1580A
AAAECnXzDMMGVedTdmUvGOkGBVmMAnGzCVA3iMrzC36CjrL3Sgky+gJ3+bnUf/OSAtpCqU
UMVIXgsLH65MRi/7XnzQAAAADGZpeHR1cmVAYWhtYQE=
-----END OPENSSH PRIVATE KEY-----
";
    /// `ssh-keygen -t ed25519 -N secret`.
    const LOCKED_ED25519: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABDeTrtu0X
1MxW2Gr960g2jzAAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIGkUmTXRaT8jyUUM
TVcMVJJtkpIIqlTQU+m7SaTUpO4GAAAAkPJ/J591rDg36aO4aRygBcvBa9cBEc6lxVQa2H
MMsh7MoUmUMFA4xrKwsEicX+GLVKRFl8oVs+cfhGakm9NVV7kyV3FI6rG9s1O8ekrH/+dN
Jl0xB6PUZH8pwIYOulHc0vIT74eV+7F00Ic8jZ9IZMgmgixMHDgr39vkSWha7uNeLDsHEP
zdbYUnMIxPdT/DZw==
-----END OPENSSH PRIVATE KEY-----
";
    /// `ssh-keygen -t ecdsa -b 384 -N ''`.
    const PLAIN_P384: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAiAAAABNlY2RzYS
1zaGEyLW5pc3RwMzg0AAAACG5pc3RwMzg0AAAAYQTzf6Yxk7K0+awf1RfudGfiOXhc9Jp1
SBO+wmLOk5J5equq/duien41NWkKUq44dE/oAI0qJKNWziIPWwXhEx4+7XYDYTR6hltMDS
ah67EjvbkAe84e/2P35WwzVATdhq0AAADYNb+Z2TW/mdkAAAATZWNkc2Etc2hhMi1uaXN0
cDM4NAAAAAhuaXN0cDM4NAAAAGEE83+mMZOytPmsH9UX7nRn4jl4XPSadUgTvsJizpOSeX
qrqv3bonp+NTVpClKuOHRP6ACNKiSjVs4iD1sF4RMePu12A2E0eoZbTA0moeuxI725AHvO
Hv9j9+VsM1QE3YatAAAAMQCd7bEEZdK+vhNPEUYsT0XP1/cJOJ1YXhnmjVOP+ytiR7bgUh
gxuUCnGpWijIbE2LYAAAAMZml4dHVyZUBhaG1hAQID
-----END OPENSSH PRIVATE KEY-----
";
    /// `ssh-keygen -t ecdsa -b 256 -N ''`.
    const PLAIN_ECDSA: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAaAAAABNlY2RzYS
1zaGEyLW5pc3RwMjU2AAAACG5pc3RwMjU2AAAAQQSavwEZgQKcuyf3LdGPDXLblrBhuA5A
nK98/2kDWbfi61tJwDftJicoa05QKuJmij+8DQgky8dh3M7K3kEitjnFAAAAoD18SlY9fE
pWAAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBJq/ARmBApy7J/ct
0Y8NctuWsGG4DkCcr3z/aQNZt+LrW0nAN+0mJyhrTlAq4maKP7wNCCTLx2HczsreQSK2Oc
UAAAAgb7aSNxA3WMmSyfkRHINIQqv++ErAcI2buzfm4qNRfVgAAAAHZWNAYWhtYQE=
-----END OPENSSH PRIVATE KEY-----
";

    /// `ahma doctor` says "run `ssh-add`" only for a key the broker cannot
    /// sign with itself, so the header has to be read exactly.
    #[test]
    fn only_an_unencrypted_ed25519_or_p384_key_is_signed_on_the_host() {
        assert!(host_signs_key_file(PLAIN_ED25519));
        assert!(host_signs_key_file(PLAIN_P384), "P-384 (SPEC R-CRED.12)");
        assert!(!host_signs_key_file(LOCKED_ED25519), "passphrase");
        assert!(!host_signs_key_file(PLAIN_ECDSA), "ecdsa P-256");
        assert!(!host_signs_key_file(
            "-----BEGIN RSA PRIVATE KEY-----\nMII=\n-----END RSA PRIVATE KEY-----"
        ));
        assert!(!host_signs_key_file("not a key"));
        assert!(!host_signs_key_file(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn*=\n-----END OPENSSH PRIVATE KEY-----"
        ));
        let truncated: String = PLAIN_ED25519.lines().take(2).collect::<Vec<_>>().join("\n");
        assert!(!host_signs_key_file(&truncated), "no END line, short body");
    }
}

#[cfg(test)]
mod key_kind_tests {
    //! Public keys made with `ssh-keygen` for these tests. They protect nothing.
    use super::*;

    const ED25519: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIHSgky+gJ3+bnUf/OSAtpCqUUMVIXgsLH65MRi/7XnzQ";
    const P256: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBJq/ARmBApy7J/ct0Y8NctuWsGG4DkCcr3z/aQNZt+LrW0nAN+0mJyhrTlAq4maKP7wNCCTLx2HczsreQSK2OcU=";
    const P384: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAzODQAAAAIbmlzdHAzODQAAABhBPN/pjGTsrT5rB/VF+50Z+I5eFz0mnVIE77CYs6Tknl6q6r926J6fjU1aQpSrjh0T+gAjSoko1bOIg9bBeETHj7tdgNhNHqGW0wNJqHrsSO9uQB7zh7/Y/flbDNUBN2GrQ==";
    const RSA_3072: &str = "AAAAB3NzaC1yc2EAAAADAQABAAABgQDF7WKLbBKz3SV7zp1movu0L5KdZlK+UuJvVztvgqR9gwcmSGZNlImPokNiJ/pwBczBvdr03szsiBK6ZOstx/h8mgTSjMb8KytH6INw7yC+Rzqy1+k9/UfQKoE2IxRqML1/oO5Syxnd2QculrVrU3qC5caBn/dVIL/xeMkqOaAvueB2EONNqQwlIAuEH4dF1vSd0scjqaYiFFfr00PXsqcVKXpd1dBiUdpg7KNuTA6VCss3XFlS63Y6YjqOCPvwdhdxykDQQHX/pVpfOjXSAWoT8dreDKN8RNUQ/KUWlb570MHj7RuvMbR7iH4+wBye3veL6vZvYVLSykoVnT3inaLcB3bZPoGy+mCvm5h7lrGc5+1Wn6g/ax7p291S8C5Vwy+g/pY7BGaKxRqi3Eu7LmjOBxvPOuMe11QVW6WxZuF76qR2fzoyTP6Ou7ftZOK9ImC5YpIpM/zT/23OJPF350CMYeB3AAl5pdkyQWliVLNjb2dt5B6bl0uPBrUwABNql+8=";

    fn kind(base64: &str) -> SshKeyKind {
        SshKeyKind::of_public_blob(&decode_base64(base64).expect("base64"))
    }

    /// A public key blob for `ssh-rsa` with a modulus of exactly `bits` bits.
    fn rsa_blob(bits: u32) -> Vec<u8> {
        let mut modulus = vec![0xffu8; (bits as usize).div_ceil(8)];
        modulus[0] = 0xff >> ((8 - bits % 8) % 8);
        // A leading zero, as the SSH wire format writes a modulus whose top bit is set.
        modulus.insert(0, 0);
        let mut blob = Vec::new();
        for part in [&b"ssh-rsa"[..], &[1, 0, 1], &modulus] {
            blob.extend_from_slice(&(part.len() as u32).to_be_bytes());
            blob.extend_from_slice(part);
        }
        blob
    }

    #[test]
    fn a_public_key_blob_tells_its_kind() {
        assert_eq!(kind(ED25519), SshKeyKind::Ed25519);
        assert_eq!(kind(P256), SshKeyKind::EcdsaP256);
        assert_eq!(kind(P384), SshKeyKind::EcdsaP384);
        assert_eq!(kind(RSA_3072), SshKeyKind::Rsa { bits: 3072 });
        assert_eq!(
            SshKeyKind::of_public_blob(&rsa_blob(2048)),
            SshKeyKind::Rsa { bits: 2048 }
        );
        assert_eq!(
            SshKeyKind::of_public_blob(&rsa_blob(3071)),
            SshKeyKind::Rsa { bits: 3071 }
        );
        let mut security_key = Vec::new();
        let name = b"sk-ssh-ed25519@openssh.com";
        security_key.extend_from_slice(&(name.len() as u32).to_be_bytes());
        security_key.extend_from_slice(name);
        assert_eq!(SshKeyKind::of_public_blob(&security_key), SshKeyKind::Other);
        assert_eq!(SshKeyKind::of_public_blob(b""), SshKeyKind::Other);
        assert_eq!(
            SshKeyKind::of_public_blob(&[0, 0, 0, 9, 1]),
            SshKeyKind::Other
        );
    }

    /// SPEC R-CRED.12: what the human reads about the key before saying yes.
    #[test]
    fn a_weak_key_type_gets_one_line_and_a_strong_one_gets_none() {
        for first in [true, false] {
            let p256 = SshKeyKind::EcdsaP256.consent_note(first).expect("P-256");
            assert!(p256.contains("P-256"), "{p256}");
            assert!(p256.contains("ssh-keygen -t ecdsa -b 384"), "{p256}");
            assert!(!p256.contains('\n'), "one line: {p256}");

            let rsa = SshKeyKind::Rsa { bits: 2048 }
                .consent_note(first)
                .expect("RSA 2048");
            assert!(rsa.contains("2048") && rsa.contains("3072"), "{rsa}");
            assert!(rsa.contains("ssh-keygen -t ecdsa -b 384"), "{rsa}");

            assert_eq!(SshKeyKind::Rsa { bits: 3072 }.consent_note(first), None);
            assert_eq!(SshKeyKind::Rsa { bits: 4096 }.consent_note(first), None);
            assert_eq!(SshKeyKind::EcdsaP384.consent_note(first), None);
            assert_eq!(SshKeyKind::Other.consent_note(first), None);
        }
    }

    /// What the consent line says and what the doctor says come from one
    /// judgement of the key's type.
    #[test]
    fn a_key_types_standing_and_its_consent_line_agree() {
        for kind in [
            SshKeyKind::Ed25519,
            SshKeyKind::EcdsaP256,
            SshKeyKind::EcdsaP384,
            SshKeyKind::Rsa { bits: 2048 },
            SshKeyKind::Rsa { bits: 3072 },
            SshKeyKind::Other,
        ] {
            let (every_time, first_time) = (kind.consent_note(false), kind.consent_note(true));
            match kind.standing() {
                KeyStanding::Replace => assert!(every_time.is_some(), "{kind:?}"),
                KeyStanding::Watch => {
                    assert!(every_time.is_none() && first_time.is_some(), "{kind:?}")
                }
                KeyStanding::Fine => assert!(first_time.is_none(), "{kind:?}"),
            }
        }
        assert_eq!(SshKeyKind::Rsa { bits: 2048 }.label(), "2048-bit RSA");
        assert_eq!(SshKeyKind::EcdsaP256.label(), "ECDSA P-256");
    }

    #[test]
    fn a_public_key_line_tells_its_kind() {
        assert_eq!(
            SshKeyKind::of_public_key_line(&format!("ssh-ed25519 {ED25519} me@laptop")),
            Some(SshKeyKind::Ed25519)
        );
        assert_eq!(
            SshKeyKind::of_public_key_line(&format!("ecdsa-sha2-nistp384 {P384}")),
            Some(SshKeyKind::EcdsaP384)
        );
        assert_eq!(
            SshKeyKind::of_public_key_line(&format!("ssh-rsa {ED25519}")),
            None,
            "the name outside must be the name inside"
        );
        assert_eq!(SshKeyKind::of_public_key_line("not a key"), None);
        assert_eq!(SshKeyKind::of_public_key_line(""), None);
    }

    /// Ed25519 stays supported; the first consent for a key says where it stands.
    #[test]
    fn an_ed25519_key_gets_its_note_at_the_first_consent_only() {
        let note = SshKeyKind::Ed25519
            .consent_note(true)
            .expect("first consent");
        assert!(note.contains("Ed25519"), "{note}");
        assert!(note.contains("no break is public"), "{note}");
        assert!(!note.contains('\n'), "one line: {note}");
        assert_eq!(SshKeyKind::Ed25519.consent_note(false), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(owner_pid: Option<u32>, expires_at: Option<u64>) -> SshSignGrant {
        SshSignGrant {
            key: "SHA256:key".into(),
            destination: format!("{HOST_PREFIX}SHA256:host"),
            label: "github.com".into(),
            workspace: PathBuf::from("/ws/repo"),
            granted_at: 1_000,
            expires_at,
            granted_by: crate::grant::GrantedBy::Named("test".into()),
            owner_pid,
        }
    }

    /// Who made an ssh-sign grant is stored as the text it always has, in the
    /// session file (JSON) and in `[[sandbox.ssh_sign]]` (TOML), and a record
    /// naming a maker this build does not know still loads, as made.
    #[test]
    fn an_ssh_sign_grant_holds_its_maker_as_the_text_it_always_has() {
        use crate::approver::ApproverSurface;
        use crate::grant::GrantedBy;
        for (by, text) in [
            (GrantedBy::from(ApproverSurface::Cli), "cli"),
            (GrantedBy::from(ApproverSurface::Tui), "tui"),
            (GrantedBy::HarnessDialog, "harness dialog"),
            (GrantedBy::Named("a newer maker".into()), "a newer maker"),
        ] {
            let mut g = grant(Some(7), None);
            g.granted_by = by;
            let json = serde_json::to_value(&g).unwrap();
            assert_eq!(json["granted_by"], text);
            assert_eq!(serde_json::from_value::<SshSignGrant>(json).unwrap(), g);
            let toml_text = toml::to_string(&g).unwrap();
            assert!(
                toml_text.contains(&format!("granted_by = \"{text}\"")),
                "{toml_text}"
            );
            assert_eq!(toml::from_str::<SshSignGrant>(&toml_text).unwrap(), g);
        }
        let mut g = grant(None, None);
        g.granted_by = GrantedBy::Unmarked;
        let toml_text = toml::to_string(&g).unwrap();
        assert!(!toml_text.contains("granted_by"), "{toml_text}");
        assert_eq!(toml::from_str::<SshSignGrant>(&toml_text).unwrap(), g);
    }

    #[test]
    fn a_grant_covers_its_key_destination_and_workspace_only() {
        let g = grant(None, Some(2_000));
        let dest = format!("{HOST_PREFIX}SHA256:host");
        assert!(g.covers("SHA256:key", &dest, Path::new("/ws/repo"), 1_500));
        assert!(g.covers("SHA256:key", &dest, Path::new("/ws/repo/sub"), 1_500));
        assert!(!g.covers("SHA256:other", &dest, Path::new("/ws/repo"), 1_500));
        assert!(!g.covers(
            "SHA256:key",
            "host:SHA256:evil",
            Path::new("/ws/repo"),
            1_500
        ));
        assert!(!g.covers("SHA256:key", &dest, Path::new("/ws/other"), 1_500));
        assert!(
            !g.covers("SHA256:key", &dest, Path::new("/ws/repo"), 2_000),
            "lapsed"
        );
    }

    #[test]
    fn session_grants_last_as_long_as_their_owner() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::session_grants::now_secs();
        let mut live = grant(Some(1), None);
        live.granted_at = now;
        let mut gone = grant(Some(2), None);
        gone.granted_at = now;
        gone.destination = "sshsig:git".into();
        record_session(dir.path(), &live).unwrap();
        record_session(dir.path(), &gone).unwrap();
        let alive = |pid: u32| pid == 1;
        assert_eq!(active_sessions(dir.path(), now, &alive), vec![live.clone()]);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "a dead owner's grant is removed"
        );
        assert!(
            active_sessions(
                dir.path(),
                now + crate::session_grants::MAX_AGE_SECS + 1,
                &alive
            )
            .is_empty(),
            "and an old one"
        );
    }

    #[test]
    fn a_persisted_grant_replaces_its_earlier_self_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        persist(
            &file,
            grant(None, Some(5_000)),
            &crate::approver::ApproverSurface::Cli,
        )
        .unwrap();
        persist(
            &file,
            grant(None, None),
            &crate::approver::ApproverSurface::Cli,
        )
        .unwrap();
        let settings = crate::config::AhmaSettings::load_from_result(&file).unwrap();
        assert_eq!(settings.sandbox.ssh_sign, vec![grant(None, None)]);
    }
}
