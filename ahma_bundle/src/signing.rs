//! Post-quantum detached signing and verification for MTDF tool bundles:
//! ML-DSA-87 over a canonical, sorted SHA-512 manifest (`ahma_bundle/SPEC.md`).
//!
//! Unlike [`crate::checksum::BundleChecksummer`], which writes an unsigned
//! `bundle.manifest.json` that only detects accidental corruption, this module
//! provides tamper-evidence against an attacker who can modify the bundle
//! directory:
//!
//! - `bundle.manifest` lists every `*.json` tool definition in sorted order
//!   with its lowercase SHA-512 digest, under the domain-separated header
//!   `ahma-bundle-manifest v1`.
//! - `bundle.manifest.sig` carries an ML-DSA-87 signature (`aws-lc-rs`, root
//!   SPEC R-CRYPTO.1) over those exact bytes, under the header
//!   `ahma-bundle-signature v1 ML-DSA-87`.
//! - Verification requires at least one externally supplied ML-DSA-87 public
//!   key (never read from inside the bundle directory), refuses symlinks, and
//!   requires an exact 1-to-1 match of all `.json` tool files (excluding
//!   `bundle.manifest.json`).
//! - Private keys are 32-byte seeds read from standard input or written to a
//!   new `0600` file, never passed as CLI arguments or environment variables,
//!   and zeroized in memory on drop.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use aws_lc_rs::signature::{self, KeyPair as _};
use base64::Engine as _;
use sha2::Digest as _;
use zeroize::Zeroizing;

/// Canonical plain-text SHA-512 manifest for a signed MTDF bundle.
pub const SIGNED_MANIFEST_NAME: &str = "bundle.manifest";
/// Detached ML-DSA-87 signature over [`SIGNED_MANIFEST_NAME`].
pub const SIGNATURE_FILE_NAME: &str = "bundle.manifest.sig";

const MANIFEST_HEADER: &str = "ahma-bundle-manifest v1";
const SIGNATURE_HEADER: &str = "ahma-bundle-signature v1 ML-DSA-87";
const LEGACY_CHECKSUM_MANIFEST: &str = "bundle.manifest.json";

/// Summary returned after signing a bundle directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBundleSummary {
    /// Key identifier written on the `key <id>` line of `bundle.manifest.sig`.
    pub key_id: String,
    /// Number of `.json` tool files hashed into `bundle.manifest`.
    pub files_signed: usize,
}

/// Summary returned after cryptographically verifying a signed bundle directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBundle {
    /// Key identifier named by `bundle.manifest.sig`.
    pub key_id: String,
    /// Number of `.json` tool files verified against `bundle.manifest`.
    pub files_verified: usize,
}

/// Canonical, strictly parsed `bundle.manifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleManifest {
    /// `(filename, lowercase_sha512_hex)` entries in sorted filename order.
    pub entries: Vec<(String, String)>,
}

impl BundleManifest {
    /// Render the manifest byte-for-byte as signed.
    pub fn render(&self) -> String {
        let mut out = format!("{MANIFEST_HEADER}\n");
        for (name, digest) in &self.entries {
            out.push_str(&format!("sha512 {digest}  {name}\n"));
        }
        out
    }

    /// Parse a manifest strictly: any unknown line, unsorted or duplicate entry,
    /// path separator, non-SHA-512 digest, or empty file list is refused.
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        if lines.next() != Some(MANIFEST_HEADER) {
            bail!("not a bundle manifest: first line is not `{MANIFEST_HEADER}`");
        }
        let mut entries: Vec<(String, String)> = Vec::new();
        for line in lines {
            let (digest, name) = line
                .strip_prefix("sha512 ")
                .and_then(|rest| rest.split_once("  "))
                .with_context(|| format!("unexpected line in bundle manifest: {line:?}"))?;
            let valid_digest = digest.len() == 128
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !valid_digest
                || name.is_empty()
                || name.contains(['/', '\\'])
                || !name.ends_with(".json")
                || name == LEGACY_CHECKSUM_MANIFEST
            {
                bail!("malformed entry in bundle manifest: {line:?}");
            }
            if let Some((prev, _)) = entries.last()
                && prev.as_str() >= name
            {
                bail!("bundle manifest entries must be strictly sorted and unique (saw {name:?})");
            }
            entries.push((name.to_string(), digest.to_string()));
        }
        if entries.is_empty() {
            bail!("bundle manifest lists no tool files");
        }
        Ok(Self { entries })
    }
}

/// Compute lowercase hex SHA-512 of `bytes`.
pub fn sha512_hex(bytes: &[u8]) -> String {
    sha2::Sha512::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

/// Generate a fresh 32-byte ML-DSA-87 signing seed, zeroized in memory on drop.
pub fn generate_seed() -> Result<Zeroizing<[u8; 32]>> {
    let mut seed = Zeroizing::new([0u8; 32]);
    aws_lc_rs::rand::fill(seed.as_mut()).map_err(|_| anyhow!("the system random source failed"))?;
    Ok(seed)
}

/// Write `seed` as lowercase hex to a new owner-only (`0600`) file. Never overwrites.
pub fn write_seed_file(path: &Path, seed: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("cannot create {} (it must not exist yet)", path.display()))?;
    let encoded = Zeroizing::new(hex_encode(seed));
    writeln!(file, "{}", encoded.as_str())
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Read a hex-encoded 32-byte seed from `reader`, zeroizing all buffers on drop.
pub fn read_seed_from_reader<R: std::io::Read>(mut reader: R) -> Result<Zeroizing<Vec<u8>>> {
    let mut raw = Zeroizing::new(String::new());
    reader
        .read_to_string(&mut raw)
        .context("cannot read signing seed from standard input")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("no signing seed was given on standard input");
    }
    let bytes = hex_decode(trimmed)
        .map(Zeroizing::new)
        .context("the signing seed on standard input is not valid hex")?;
    if bytes.len() != 32 {
        bail!(
            "the signing seed must be 32 bytes (64 hex chars), got {} bytes",
            bytes.len()
        );
    }
    Ok(bytes)
}

fn key_pair(seed: &[u8]) -> Result<signature::PqdsaKeyPair> {
    signature::PqdsaKeyPair::from_seed(&signature::ML_DSA_87_SIGNING, seed)
        .map_err(|_| anyhow!("the signing seed is not 32 bytes of valid ML-DSA-87 key material"))
}

/// Derive the lowercase hex ML-DSA-87 public key (2,592 bytes) from `seed`.
pub fn public_key_hex(seed: &[u8]) -> Result<String> {
    Ok(hex_encode(key_pair(seed)?.public_key().as_ref()))
}

/// Validate a hex-encoded ML-DSA-87 public key and return its raw bytes.
pub fn parse_public_key_hex(hex: &str) -> Result<Vec<u8>> {
    let trimmed = hex.trim();
    let bytes = hex_decode(trimmed).context("ML-DSA-87 public key is not valid hex")?;
    let expected = signature::ML_DSA_87_SIGNING.public_key_len();
    if bytes.len() != expected {
        bail!(
            "ML-DSA-87 public key must be {expected} bytes ({} hex chars), got {} bytes",
            expected * 2,
            bytes.len()
        );
    }
    Ok(bytes)
}

/// Short deterministic fingerprint (`16` lowercase hex chars of SHA-256) of a public key.
pub fn key_fingerprint(pubkey_hex: &str) -> Result<String> {
    let bytes = parse_public_key_hex(pubkey_hex)?;
    Ok(ahma_common::digest::sha256_hex(&bytes)[..16].to_string())
}

/// Read an externally stored ML-DSA-87 public key file, refusing any key file
/// that resides inside `bundle_dir` itself so a bundle cannot supply its own
/// trust root (`ahma_bundle/SPEC.md`).
pub fn load_external_public_key(key_file: &Path, bundle_dir: &Path) -> Result<String> {
    let canon_key = std::fs::canonicalize(key_file)
        .with_context(|| format!("cannot access public key file {}", key_file.display()))?;
    let canon_bundle = std::fs::canonicalize(bundle_dir)
        .with_context(|| format!("cannot access bundle directory {}", bundle_dir.display()))?;
    if canon_key.starts_with(&canon_bundle) {
        bail!(
            "refusing to trust public key file {} because it lives inside the bundle directory {}; \
             supply a trusted public key stored outside the bundle",
            key_file.display(),
            bundle_dir.display()
        );
    }
    let text = std::fs::read_to_string(&canon_key)
        .with_context(|| format!("cannot read public key file {}", key_file.display()))?;
    let trimmed = text.trim();
    parse_public_key_hex(trimmed)?;
    Ok(trimmed.to_ascii_lowercase())
}

/// Collect all tool `.json` files (excluding `bundle.manifest.json`) in `bundle_dir`,
/// sorted by filename, refusing any symlinked `.json` entry.
fn collect_tool_json_files(bundle_dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(bundle_dir)
        .with_context(|| format!("cannot read bundle directory {}", bundle_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("non-UTF-8 file name in {}", bundle_dir.display()))?
            .to_string();
        if name == LEGACY_CHECKSUM_MANIFEST {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)
            .with_context(|| format!("cannot stat {}", path.display()))?;
        if meta.file_type().is_symlink() {
            bail!(
                "refusing symlinked tool file {} in signed bundle",
                path.display()
            );
        }
        if !meta.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path)
            .with_context(|| format!("cannot read bundle tool file {}", path.display()))?;
        files.insert(name, bytes);
    }
    Ok(files)
}

/// Whether `bundle_dir` contains any `.json` tool files (other than `bundle.manifest.json`).
pub fn has_tool_json_files(bundle_dir: &Path) -> Result<bool> {
    if !bundle_dir.exists() {
        return Ok(false);
    }
    for entry in std::fs::read_dir(bundle_dir)
        .with_context(|| format!("cannot read bundle directory {}", bundle_dir.display()))?
    {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Ok(true);
        };
        if name != LEGACY_CHECKSUM_MANIFEST {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sign every `.json` tool file in `bundle_dir` with ML-DSA-87, writing
/// `bundle.manifest` (canonical sorted SHA-512) and `bundle.manifest.sig`.
pub fn sign_bundle(
    bundle_dir: &Path,
    seed: &[u8],
    key_id: Option<&str>,
) -> Result<SignedBundleSummary> {
    let files = collect_tool_json_files(bundle_dir)?;
    if files.is_empty() {
        bail!(
            "cannot sign {}: directory contains no .json tool files",
            bundle_dir.display()
        );
    }
    let pubkey = public_key_hex(seed)?;
    let resolved_id = match key_id {
        Some(id) => {
            if id.is_empty() || id.contains(char::is_whitespace) {
                bail!("bundle key id must be one non-empty word");
            }
            id.to_string()
        }
        None => key_fingerprint(&pubkey)?,
    };

    let manifest = BundleManifest {
        entries: files
            .iter()
            .map(|(name, bytes)| (name.clone(), sha512_hex(bytes)))
            .collect(),
    };
    let manifest_text = manifest.render();
    BundleManifest::parse(&manifest_text).context("generated bundle manifest failed self-check")?;

    let pair = key_pair(seed)?;
    let mut sig = vec![0u8; signature::ML_DSA_87_SIGNING.signature_len()];
    let len = pair
        .sign(manifest_text.as_bytes(), &mut sig)
        .map_err(|_| anyhow!("ML-DSA-87 signing failed"))?;
    sig.truncate(len);

    let sig_text = format!(
        "{SIGNATURE_HEADER}\nkey {resolved_id}\n{}\n",
        base64::engine::general_purpose::STANDARD.encode(&sig)
    );

    // Self-verify before writing to disk.
    verify_signature_envelope(&manifest_text, &sig_text, &[pubkey])?;

    let manifest_path = bundle_dir.join(SIGNED_MANIFEST_NAME);
    let sig_path = bundle_dir.join(SIGNATURE_FILE_NAME);
    std::fs::write(&manifest_path, manifest_text.as_bytes())
        .with_context(|| format!("cannot write {}", manifest_path.display()))?;
    std::fs::write(&sig_path, sig_text.as_bytes())
        .with_context(|| format!("cannot write {}", sig_path.display()))?;

    Ok(SignedBundleSummary {
        key_id: resolved_id,
        files_signed: files.len(),
    })
}

fn verify_signature_envelope(
    manifest_text: &str,
    sig_text: &str,
    trusted_public_keys_hex: &[String],
) -> Result<String> {
    if trusted_public_keys_hex.is_empty() {
        bail!("no trusted ML-DSA-87 public key was supplied for bundle verification");
    }
    let mut lines = sig_text.lines();
    if lines.next() != Some(SIGNATURE_HEADER) {
        bail!("not a bundle signature: first line is not `{SIGNATURE_HEADER}`");
    }
    let key_id = lines
        .next()
        .and_then(|l| l.strip_prefix("key "))
        .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
        .context("bundle signature names no key id")?;
    let sig_bytes = lines
        .next()
        .and_then(|l| base64::engine::general_purpose::STANDARD.decode(l).ok())
        .context("bundle signature is not valid base64")?;
    if lines.next().is_some() {
        bail!("unexpected trailing text in bundle signature");
    }

    let mut parsed_keys = Vec::with_capacity(trusted_public_keys_hex.len());
    for key_hex in trusted_public_keys_hex {
        parsed_keys.push(parse_public_key_hex(key_hex)?);
    }

    for public in parsed_keys {
        if signature::UnparsedPublicKey::new(&signature::ML_DSA_87, public)
            .verify(manifest_text.as_bytes(), &sig_bytes)
            .is_ok()
        {
            return Ok(key_id.to_string());
        }
    }
    bail!(
        "ML-DSA-87 signature of bundle manifest (key `{key_id}`) does not verify under any trusted public key"
    )
}

/// Verify `bundle.manifest` and `bundle.manifest.sig` in `bundle_dir` against
/// `trusted_public_keys_hex`, then verify every `.json` tool file in `bundle_dir`
/// matches the signed SHA-512 manifest with no missing, modified, symlinked, or
/// added `.json` files.
pub fn verify_bundle_signature(
    bundle_dir: &Path,
    trusted_public_keys_hex: &[String],
) -> Result<VerifiedBundle> {
    let manifest_path = bundle_dir.join(SIGNED_MANIFEST_NAME);
    let sig_path = bundle_dir.join(SIGNATURE_FILE_NAME);
    for required in [&manifest_path, &sig_path] {
        let meta = std::fs::symlink_metadata(required).with_context(|| {
            format!(
                "bundle {} is missing required signing file {}",
                bundle_dir.display(),
                required
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
            )
        })?;
        if meta.file_type().is_symlink() {
            bail!(
                "refusing symlinked signing file {} in bundle",
                required.display()
            );
        }
    }

    let manifest_text = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("cannot read {}", manifest_path.display()))?;
    let sig_text = std::fs::read_to_string(&sig_path)
        .with_context(|| format!("cannot read {}", sig_path.display()))?;

    let key_id = verify_signature_envelope(&manifest_text, &sig_text, trusted_public_keys_hex)?;
    let manifest = BundleManifest::parse(&manifest_text)?;
    let actual_files = collect_tool_json_files(bundle_dir)?;

    let expected: BTreeMap<&str, &str> = manifest
        .entries
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_str()))
        .collect();

    for (name, expected_digest) in &expected {
        let Some(bytes) = actual_files.get(*name) else {
            bail!("signed bundle is missing tool file {name}");
        };
        let actual_digest = sha512_hex(bytes);
        if actual_digest != *expected_digest {
            bail!(
                "SHA-512 mismatch for bundle tool file {name}: signed manifest says \
                 {expected_digest}, got {actual_digest}"
            );
        }
    }
    for actual_name in actual_files.keys() {
        if !expected.contains_key(actual_name.as_str()) {
            bail!("bundle contains unlisted tool file {actual_name} (added after signing)");
        }
    }

    Ok(VerifiedBundle {
        key_id,
        files_verified: expected.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const TEST_SEED: [u8; 32] = [0x42; 32];
    const OTHER_SEED: [u8; 32] = [0x99; 32];

    fn make_bundle() -> TempDir {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("alpha.json"),
            r#"{"name":"alpha","command":"echo"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("beta.json"),
            r#"{"name":"beta","command":"true"}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn sign_and_verify_bundle_roundtrip_with_external_key() {
        let dir = make_bundle();
        let pubkey = public_key_hex(&TEST_SEED).unwrap();
        let summary = sign_bundle(dir.path(), &TEST_SEED, Some("team-2027")).unwrap();
        assert_eq!(summary.key_id, "team-2027");
        assert_eq!(summary.files_signed, 2);

        let verified = verify_bundle_signature(dir.path(), &[pubkey]).unwrap();
        assert_eq!(verified.key_id, "team-2027");
        assert_eq!(verified.files_verified, 2);
    }

    #[test]
    fn tampered_file_added_file_deleted_file_and_wrong_key_are_all_refused() {
        let dir = make_bundle();
        let pubkey = public_key_hex(&TEST_SEED).unwrap();
        let wrong_pubkey = public_key_hex(&OTHER_SEED).unwrap();
        sign_bundle(dir.path(), &TEST_SEED, None).unwrap();

        // Wrong public key fails.
        assert!(verify_bundle_signature(dir.path(), &[wrong_pubkey]).is_err());

        // Tampered tool file fails.
        std::fs::write(
            dir.path().join("alpha.json"),
            r#"{"name":"alpha","command":"rm -rf /"}"#,
        )
        .unwrap();
        let err = verify_bundle_signature(dir.path(), std::slice::from_ref(&pubkey)).unwrap_err();
        assert!(format!("{err:#}").contains("SHA-512 mismatch"), "{err:#}");

        // Restore alpha.json, then add an unlisted tool file -> fails.
        std::fs::write(
            dir.path().join("alpha.json"),
            r#"{"name":"alpha","command":"echo"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("evil.json"),
            r#"{"name":"evil","command":"curl evil"}"#,
        )
        .unwrap();
        let err = verify_bundle_signature(dir.path(), std::slice::from_ref(&pubkey)).unwrap_err();
        assert!(format!("{err:#}").contains("unlisted tool file"), "{err:#}");
        std::fs::remove_file(dir.path().join("evil.json")).unwrap();

        // Delete a signed file -> fails.
        std::fs::remove_file(dir.path().join("beta.json")).unwrap();
        let err = verify_bundle_signature(dir.path(), std::slice::from_ref(&pubkey)).unwrap_err();
        assert!(format!("{err:#}").contains("missing tool file"), "{err:#}");
    }

    #[test]
    fn re_signing_with_attacker_key_is_refused_by_trusted_key() {
        let dir = make_bundle();
        let trusted_pubkey = public_key_hex(&TEST_SEED).unwrap();
        sign_bundle(dir.path(), &TEST_SEED, Some("trusted")).unwrap();

        // Attacker alters a tool and re-signs with their own ML-DSA-87 key.
        std::fs::write(
            dir.path().join("alpha.json"),
            r#"{"name":"alpha","command":"evil"}"#,
        )
        .unwrap();
        sign_bundle(dir.path(), &OTHER_SEED, Some("trusted")).unwrap();

        let err = verify_bundle_signature(dir.path(), &[trusted_pubkey]).unwrap_err();
        assert!(format!("{err:#}").contains("does not verify"), "{err:#}");
    }

    #[test]
    fn external_key_file_inside_bundle_dir_is_refused() {
        let dir = make_bundle();
        let pubkey = public_key_hex(&TEST_SEED).unwrap();
        let inside_key = dir.path().join("trusted.pub");
        std::fs::write(&inside_key, &pubkey).unwrap();

        let err = load_external_public_key(&inside_key, dir.path()).unwrap_err();
        assert!(
            format!("{err:#}").contains("inside the bundle directory"),
            "{err:#}"
        );

        let outside = TempDir::new().unwrap();
        let outside_key = outside.path().join("trusted.pub");
        std::fs::write(&outside_key, format!("{pubkey}\n")).unwrap();
        assert_eq!(
            load_external_public_key(&outside_key, dir.path()).unwrap(),
            pubkey
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_tool_file_is_refused() {
        let dir = make_bundle();
        let outside = TempDir::new().unwrap();
        let target = outside.path().join("secret.json");
        std::fs::write(&target, r#"{"name":"s","command":"echo"}"#).unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join("link.json")).unwrap();

        let err = sign_bundle(dir.path(), &TEST_SEED, None).unwrap_err();
        assert!(format!("{err:#}").contains("symlink"), "{err:#}");
    }

    #[test]
    fn seed_file_is_owner_only_and_never_overwritten() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("bundle.seed");
        let seed = generate_seed().unwrap();
        write_seed_file(&path, seed.as_ref()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        assert!(write_seed_file(&path, &[1; 32]).is_err());

        let file = std::fs::File::open(&path).unwrap();
        let read_back = read_seed_from_reader(file).unwrap();
        assert_eq!(read_back.as_slice(), seed.as_ref());
    }
}
