//! The second release signature (SPEC R-SIGN.6): ML-DSA-87 over a manifest of
//! SHA-512 digests.
//!
//! Sigstore (see the parent module) proves a release came out of this repository's
//! workflow, with ECDSA P-256 keys and SHA-256 digests: all classical. This module
//! adds a signature of a different family over the same release, made with a key
//! whose public half is pinned in the binary. An update must pass both, so breaking
//! either family alone forges nothing.
//!
//! The manifest is plain text, so a person can read what was signed:
//!
//! ```text
//! ahma-release-manifest v1
//! version 0.24.0
//! sha512 <128 hex digits>  ahma-release-linux-x86_64.tar.gz
//! sha512 <128 hex digits>  ahma-linux-x86_64
//! ```
//!
//! The signature covers those bytes exactly. The first line separates this use of
//! the key from any other, and the `version` line is what stops an old, honestly
//! signed release from being served under a newer tag.

use anyhow::{Context, Result, anyhow, bail};
use aws_lc_rs::signature::{self, KeyPair as _};
use base64::Engine as _;
use sha2::Digest as _;

/// The release asset that holds the manifest.
pub const MANIFEST_NAME: &str = "RELEASE-MANIFEST";
/// The release asset that holds the manifest's signature.
pub const SIGNATURE_NAME: &str = "RELEASE-MANIFEST.sig";

const HEADER: &str = "ahma-release-manifest v1";
const SIGNATURE_HEADER: &str = "ahma-release-signature v1 ML-DSA-87";

/// A public key this build accepts release manifests from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedKey {
    /// A short name for the key, written in each signature so a rotation is
    /// visible: by convention the year it was made, `2027a`.
    pub id: &'static str,
    /// The ML-DSA-87 public key, in hex (2592 bytes).
    pub public_key_hex: &'static str,
}

/// What this build requires of a release's second signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pins {
    /// The keys accepted. Two during a rotation, so releases signed with either verify.
    pub keys: &'static [PinnedKey],
    /// The first release that carries the signature. Releases from this one on must
    /// verify; an older one, which a person can still ask for by tag, has none.
    pub required_from: &'static str,
}

/// The pins compiled into this build.
///
/// `None` until the release key exists: the code path is wired and tested, and
/// nothing is required of a release. Setting this is the activation step in
/// `docs/release-signing.md`, done in the same change that stores the private
/// key as the release secret.
pub const PINS: Option<Pins> = None;

/// What an update does about the second signature for the release `version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// No key is pinned in this build.
    Inactive,
    /// The release is older than the first signed one.
    Predates,
    /// The manifest and its signature must verify.
    Required(Pins),
}

/// Decide the requirement for the release `version` under `pins`. A version that
/// cannot be read is treated as current: it must verify.
pub fn requirement(pins: Option<Pins>, version: &str) -> Requirement {
    use ahma_common::exe_identity::parse_semver;
    let Some(pins) = pins else {
        return Requirement::Inactive;
    };
    match (parse_semver(version), parse_semver(pins.required_from)) {
        (Some(release), Some(first)) if release < first => Requirement::Predates,
        _ => Requirement::Required(pins),
    }
}

/// The SHA-512 of `bytes`, in lower-case hex.
pub fn sha512_hex(bytes: &[u8]) -> String {
    sha2::Sha512::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A release manifest: the version, and the SHA-512 of every file in the release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    /// `(file name, sha512 hex)`, in the order written.
    pub entries: Vec<(String, String)>,
}

impl Manifest {
    /// The manifest's text: what is signed, byte for byte.
    pub fn render(&self) -> String {
        let mut text = format!("{HEADER}\nversion {}\n", self.version);
        for (name, digest) in &self.entries {
            text.push_str(&format!("sha512 {digest}  {name}\n"));
        }
        text
    }

    /// Read a manifest strictly. Anything this version does not write is an error:
    /// a signed file is not a place for lines a reader skips.
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            bail!("not a release manifest: the first line is not `{HEADER}`");
        }
        let version = lines
            .next()
            .and_then(|l| l.strip_prefix("version "))
            .filter(|v| !v.is_empty() && !v.contains(char::is_whitespace))
            .context("the release manifest has no `version` line")?
            .to_string();
        let mut entries: Vec<(String, String)> = Vec::new();
        for line in lines {
            let (digest, name) = line
                .strip_prefix("sha512 ")
                .and_then(|rest| rest.split_once("  "))
                .with_context(|| format!("unexpected line in the release manifest: {line:?}"))?;
            let well_formed = digest.len() == 128
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !well_formed || name.is_empty() || name.contains(['/', '\\']) {
                bail!("malformed entry in the release manifest: {line:?}");
            }
            if entries.iter().any(|(n, _)| n == name) {
                bail!("the release manifest lists {name} twice");
            }
            entries.push((name.to_string(), digest.to_string()));
        }
        if entries.is_empty() {
            bail!("the release manifest lists no files");
        }
        Ok(Self { version, entries })
    }

    /// The SHA-512 the manifest records for `name`.
    pub fn digest_of(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_str())
    }
}

/// A new signing seed: 32 random bytes, the whole private key.
pub fn generate_seed() -> Result<[u8; 32]> {
    let mut seed = [0u8; 32];
    aws_lc_rs::rand::fill(&mut seed).map_err(|_| anyhow!("the system random source failed"))?;
    Ok(seed)
}

fn key_pair(seed: &[u8]) -> Result<signature::PqdsaKeyPair> {
    signature::PqdsaKeyPair::from_seed(&signature::ML_DSA_87_SIGNING, seed)
        .map_err(|_| anyhow!("the signing seed is not 32 bytes of key material"))
}

/// The public key of `seed`, in hex: what goes into [`PinnedKey::public_key_hex`].
pub fn public_key_hex(seed: &[u8]) -> Result<String> {
    Ok(hex_encode(key_pair(seed)?.public_key().as_ref()))
}

/// Sign `manifest_text` with `seed`, returning the text of the signature file.
pub fn sign(manifest_text: &str, key_id: &str, seed: &[u8]) -> Result<String> {
    Manifest::parse(manifest_text).context("refusing to sign")?;
    if key_id.is_empty() || key_id.contains(char::is_whitespace) {
        bail!("a key id is one word");
    }
    let pair = key_pair(seed)?;
    let mut sig = vec![0u8; signature::ML_DSA_87_SIGNING.signature_len()];
    let len = pair
        .sign(manifest_text.as_bytes(), &mut sig)
        .map_err(|_| anyhow!("signing failed"))?;
    sig.truncate(len);
    Ok(format!(
        "{SIGNATURE_HEADER}\nkey {key_id}\n{}\n",
        base64::engine::general_purpose::STANDARD.encode(sig)
    ))
}

/// Check that `signature_text` is a signature of `manifest_text` by one of `keys`.
///
/// The signature names its key, and only that key is tried: a signature that
/// names a key this build does not pin fails with that name, which is what a
/// person needs to see after a rotation.
pub fn verify_signature(
    manifest_text: &str,
    signature_text: &str,
    keys: &[PinnedKey],
) -> Result<()> {
    let mut lines = signature_text.lines();
    if lines.next() != Some(SIGNATURE_HEADER) {
        bail!("not a release signature: the first line is not `{SIGNATURE_HEADER}`");
    }
    let key_id = lines
        .next()
        .and_then(|l| l.strip_prefix("key "))
        .context("the release signature names no key")?;
    let sig = lines
        .next()
        .and_then(|l| base64::engine::general_purpose::STANDARD.decode(l).ok())
        .context("the release signature is not base64")?;
    if lines.next().is_some() {
        bail!("unexpected text after the release signature");
    }
    let key = keys.iter().find(|k| k.id == key_id).with_context(|| {
        format!(
            "the release is signed with key `{key_id}`, which this ahma does not know (it \
             knows: {}). If the key was rotated, install a newer ahma with the install \
             script.",
            keys.iter().map(|k| k.id).collect::<Vec<_>>().join(", ")
        )
    })?;
    let public = hex_decode(key.public_key_hex)
        .with_context(|| format!("the pinned key `{key_id}` is not hex"))?;
    signature::UnparsedPublicKey::new(&signature::ML_DSA_87, public)
        .verify(manifest_text.as_bytes(), &sig)
        .map_err(|_| {
            anyhow!(
                "the ML-DSA-87 signature of the release manifest does not verify (key `{key_id}`)"
            )
        })
}

/// The whole check for one downloaded file: the manifest is signed by a pinned
/// key, it is the manifest of `version`, and it records `file`'s SHA-512.
pub fn verify_file(
    manifest_text: &str,
    signature_text: &str,
    keys: &[PinnedKey],
    version: &str,
    file_name: &str,
    file: &[u8],
) -> Result<()> {
    verify_signature(manifest_text, signature_text, keys)?;
    let manifest = Manifest::parse(manifest_text)?;
    if manifest.version != version {
        bail!(
            "the signed release manifest is for ahma {}, not {version}: an older release \
             is being served in this one's place",
            manifest.version
        );
    }
    let expected = manifest
        .digest_of(file_name)
        .with_context(|| format!("the signed release manifest does not list {file_name}"))?;
    let actual = sha512_hex(file);
    if actual != expected {
        bail!(
            "SHA-512 mismatch for {file_name}: the signed manifest says {expected}, got {actual}"
        );
    }
    Ok(())
}

/// Refuse a "latest" release that predates the second signature (SPEC R-SIGN.6).
///
/// A release a person asks for by tag may be older than the first signed one. The
/// release GitHub calls latest may not: otherwise forging the classical
/// attestation of an archive labelled with an old version would be enough.
pub fn latest_must_be_signed(pins: Option<Pins>, version: &str) -> Result<()> {
    if requirement(pins, version) == Requirement::Predates {
        let first = pins.map(|p| p.required_from).unwrap_or_default();
        bail!(
            "the latest release is reported as ahma {version}, older than {first}, the \
             first release with an ML-DSA-87 signature. Refusing it: an update moves \
             forward. To install an older release on purpose, name it: `ahma update \
             v{version}`"
        );
    }
    Ok(())
}

/// What the release workflow's signing step does with the manifest (SPEC R-SIGN.6).
///
/// - No key pinned in this build: nothing is signed, `Ok(None)`.
/// - A key pinned and no seed: an error, so the release fails before it is
///   published rather than shipping one every updater would refuse.
/// - A key pinned and a seed: the seed must be the private half of a pinned
///   key. The signature names that key and is verified before it is returned.
pub fn sign_for_release(
    manifest_text: &str,
    seed: Option<&[u8]>,
    pins: Option<Pins>,
) -> Result<Option<String>> {
    let Some(pins) = pins else {
        return Ok(None);
    };
    let seed = seed.context(
        "this build pins a release key, so the release must be signed, and no signing \
         seed was given (the RELEASE_SIGNING_SEED secret is missing or empty)",
    )?;
    let public = public_key_hex(seed)?;
    let key = pins
        .keys
        .iter()
        .find(|k| k.public_key_hex.eq_ignore_ascii_case(&public))
        .context(
            "the signing seed is not the private half of any key pinned in this build: \
             the secret and the pin do not match",
        )?;
    let signature = sign(manifest_text, key.id, seed)?;
    verify_signature(manifest_text, &signature, pins.keys)?;
    Ok(Some(signature))
}

/// Maintainer commands, hidden from `ahma --help`: the release workflow runs
/// `create` and `sign`, and a maintainer runs `keygen` once per key
/// (`docs/release-signing.md`). A seed is read from standard input or written to
/// a file, never passed as an argument or an environment variable of `ahma`.
#[derive(clap::Subcommand, Debug, Clone)]
pub enum ManifestCommand {
    /// Make a new signing key. The seed (the private key) is written to a new file only its owner can read; the public key, which is pinned in the source, is printed.
    Keygen {
        /// Where to write the seed. Never an existing file.
        #[arg(long)]
        seed_out: std::path::PathBuf,
    },
    /// Print the public key of the seed given on standard input, to confirm a stored seed still matches the pinned key.
    PublicKey,
    /// Write the manifest of the given files for a release version.
    Create {
        /// The release version, without the `v`.
        #[arg(long)]
        version: String,
        /// Where to write the manifest.
        #[arg(long)]
        out: std::path::PathBuf,
        /// The release's files. Each is listed under its file name.
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
    /// Sign a manifest with the seed given on standard input. Signs only when this build pins a key, names the pinned key the seed belongs to, and checks the signature before writing it.
    Sign {
        /// The manifest to sign.
        manifest: std::path::PathBuf,
        /// Where to write the signature.
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Check a manifest and its signature against the keys pinned in this build.
    Check {
        manifest: std::path::PathBuf,
        signature: std::path::PathBuf,
    },
}

/// The seed on standard input, in hex; `None` when nothing was given.
fn seed_from_stdin() -> Result<Option<Vec<u8>>> {
    let text = std::io::read_to_string(std::io::stdin()).context("cannot read the seed")?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    hex_decode(text)
        .map(Some)
        .context("the seed on standard input is not hex")
}

/// Write `seed` to a new file only its owner can read.
fn write_seed_file(path: &std::path::Path, seed: &[u8]) -> Result<()> {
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
    writeln!(file, "{}", hex_encode(seed))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// The manifest of `files` for `version`, each listed under its file name.
fn create(version: &str, files: &[std::path::PathBuf]) -> Result<String> {
    let mut entries = Vec::new();
    for file in files {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} has no file name", file.display()))?;
        let bytes =
            std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        entries.push((name.to_string(), sha512_hex(&bytes)));
    }
    let text = Manifest {
        version: version.to_string(),
        entries,
    }
    .render();
    Manifest::parse(&text).context("the manifest written would not read back")?;
    Ok(text)
}

/// Run a maintainer command.
pub fn run_cli(command: ManifestCommand) -> Result<()> {
    match command {
        ManifestCommand::Keygen { seed_out } => {
            let seed = generate_seed()?;
            write_seed_file(&seed_out, &seed)?;
            println!(
                "The seed (the private key) is in {}. Store it as the release secret and \
                 in one offline place, then delete this file. Never commit it.",
                seed_out.display()
            );
            println!("The public key, to pin in ahma_update/src/verify/release_manifest.rs:");
            println!("{}", public_key_hex(&seed)?);
            Ok(())
        }
        ManifestCommand::PublicKey => {
            let seed = seed_from_stdin()?.context("no seed on standard input")?;
            println!("{}", public_key_hex(&seed)?);
            Ok(())
        }
        ManifestCommand::Create {
            version,
            out,
            files,
        } => {
            let text = create(&version, &files)?;
            std::fs::write(&out, text).with_context(|| format!("cannot write {}", out.display()))
        }
        ManifestCommand::Sign { manifest, out } => {
            let seed = seed_from_stdin()?;
            let text = std::fs::read_to_string(&manifest)
                .with_context(|| format!("cannot read {}", manifest.display()))?;
            match sign_for_release(&text, seed.as_deref(), PINS)? {
                Some(signature) => {
                    std::fs::write(&out, signature)
                        .with_context(|| format!("cannot write {}", out.display()))?;
                    println!("Signed {} as {}.", manifest.display(), out.display());
                }
                None => println!(
                    "No release key is pinned in this build, so nothing was signed \
                     (docs/release-signing.md says how to add one)."
                ),
            }
            Ok(())
        }
        ManifestCommand::Check {
            manifest,
            signature,
        } => {
            let pins = PINS.context("no release key is pinned in this build")?;
            let text = std::fs::read_to_string(&manifest)
                .with_context(|| format!("cannot read {}", manifest.display()))?;
            let sig = std::fs::read_to_string(&signature)
                .with_context(|| format!("cannot read {}", signature.display()))?;
            verify_signature(&text, &sig, pins.keys)?;
            println!(
                "The manifest for ahma {} is signed by a pinned key.",
                Manifest::parse(&text)?.version
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seed made for these tests. It signs nothing real.
    const SEED: [u8; 32] = [7; 32];

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    fn pinned(id: &'static str, seed: &[u8]) -> PinnedKey {
        PinnedKey {
            id,
            public_key_hex: leak(public_key_hex(seed).unwrap()),
        }
    }

    fn manifest(version: &str, files: &[(&str, &[u8])]) -> String {
        Manifest {
            version: version.to_string(),
            entries: files
                .iter()
                .map(|(name, bytes)| (name.to_string(), sha512_hex(bytes)))
                .collect(),
        }
        .render()
    }

    #[test]
    fn sha512_matches_the_standard_test_vector() {
        assert_eq!(
            sha512_hex(b"abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn a_manifest_reads_back_as_written() {
        let text = manifest("0.24.0", &[("a.tar.gz", b"one"), ("ahma-linux", b"two")]);
        assert!(text.starts_with("ahma-release-manifest v1\nversion 0.24.0\nsha512 "));
        let parsed = Manifest::parse(&text).unwrap();
        assert_eq!(parsed.version, "0.24.0");
        assert_eq!(
            parsed.digest_of("ahma-linux"),
            Some(sha512_hex(b"two").as_str())
        );
        assert_eq!(parsed.digest_of("absent"), None);
        assert_eq!(parsed.render(), text);
    }

    /// A signed file has no lines a reader skips.
    #[test]
    fn a_manifest_with_anything_unexpected_is_refused() {
        let good = manifest("0.24.0", &[("a", b"one")]);
        let digest = sha512_hex(b"one");
        for (bad, why) in [
            (good.replacen("v1", "v2", 1), "another format version"),
            (good.replacen("version 0.24.0\n", "", 1), "no version"),
            (format!("{good}# a comment\n"), "a comment"),
            (format!("{good}\n"), "a blank line"),
            (format!("{good}sha512 {digest}  a\n"), "a file listed twice"),
            (format!("{good}sha512 {digest}  ../a\n"), "a path"),
            (format!("{good}sha512 abc  b\n"), "a short digest"),
            (
                format!("{good}sha512 {}  b\n", digest.to_uppercase()),
                "an upper-case digest",
            ),
            (format!("{good}sha256 {digest}  b\n"), "another digest"),
            (
                "ahma-release-manifest v1\nversion 0.24.0\n".to_string(),
                "no files",
            ),
        ] {
            assert!(Manifest::parse(&bad).is_err(), "{why}: {bad:?}");
        }
    }

    #[test]
    fn a_signature_verifies_with_its_key_and_with_nothing_else() {
        let text = manifest("0.24.0", &[("a.tar.gz", b"archive")]);
        let signature = sign(&text, "2027a", &SEED).unwrap();
        assert!(signature.starts_with("ahma-release-signature v1 ML-DSA-87\nkey 2027a\n"));
        let keys = [pinned("2027a", &SEED)];
        verify_signature(&text, &signature, &keys).expect("verifies");

        // One changed byte of the manifest.
        let other = text.replacen("0.24.0", "0.24.1", 1);
        let err = verify_signature(&other, &signature, &keys).unwrap_err();
        assert!(format!("{err:#}").contains("does not verify"), "{err:#}");

        // Another key under the same name.
        let impostor = [pinned("2027a", &[8; 32])];
        assert!(verify_signature(&text, &signature, &impostor).is_err());

        // A key this build does not know is named in the error.
        let rotated = [pinned("2028a", &SEED)];
        let err = verify_signature(&text, &signature, &rotated).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("`2027a`") && err.contains("2028a"), "{err}");

        // During a rotation both keys are pinned and either signature verifies.
        let both = [pinned("2028a", &[8; 32]), pinned("2027a", &SEED)];
        verify_signature(&text, &signature, &both).expect("the old key during rotation");
    }

    #[test]
    fn a_signature_file_with_anything_unexpected_is_refused() {
        let text = manifest("0.24.0", &[("a", b"one")]);
        let signature = sign(&text, "2027a", &SEED).unwrap();
        let keys = [pinned("2027a", &SEED)];
        for bad in [
            signature.replacen("ML-DSA-87", "ML-DSA-65", 1),
            signature.replacen("key 2027a\n", "", 1),
            format!("{signature}extra\n"),
            "ahma-release-signature v1 ML-DSA-87\nkey 2027a\nnot base64!\n".to_string(),
            String::new(),
        ] {
            assert!(verify_signature(&text, &bad, &keys).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn signing_refuses_what_it_could_not_verify_later() {
        let text = manifest("0.24.0", &[("a", b"one")]);
        assert!(sign("not a manifest", "2027a", &SEED).is_err());
        assert!(sign(&text, "two words", &SEED).is_err());
        assert!(sign(&text, "", &SEED).is_err());
        assert!(sign(&text, "2027a", &[1; 31]).is_err(), "a short seed");
        assert_eq!(generate_seed().unwrap().len(), 32);
        assert_ne!(generate_seed().unwrap(), generate_seed().unwrap());
    }

    /// SPEC R-SIGN.6: the three things an update checks, each failing on its own.
    #[test]
    fn a_downloaded_file_must_be_the_one_the_signed_manifest_of_that_version_lists() {
        let archive: &[u8] = b"the archive";
        let text = manifest("0.24.0", &[("ahma-release-x.tar.gz", archive)]);
        let signature = sign(&text, "2027a", &SEED).unwrap();
        let keys = [pinned("2027a", &SEED)];
        let check = |version: &str, name: &str, bytes: &[u8]| {
            verify_file(&text, &signature, &keys, version, name, bytes)
                .map_err(|e| format!("{e:#}"))
        };
        assert_eq!(check("0.24.0", "ahma-release-x.tar.gz", archive), Ok(()));

        let tampered = check("0.24.0", "ahma-release-x.tar.gz", b"another archive").unwrap_err();
        assert!(tampered.contains("SHA-512 mismatch"), "{tampered}");

        // An old release, honestly signed, served under a newer tag.
        let replayed = check("0.25.0", "ahma-release-x.tar.gz", archive).unwrap_err();
        assert!(
            replayed.contains("is for ahma 0.24.0, not 0.25.0"),
            "{replayed}"
        );

        let unlisted = check("0.24.0", "ahma-release-y.tar.gz", archive).unwrap_err();
        assert!(unlisted.contains("does not list"), "{unlisted}");

        // The signature is checked before anything in the manifest is believed.
        let forged = manifest("0.24.0", &[("ahma-release-x.tar.gz", b"another archive")]);
        let err = verify_file(
            &forged,
            &signature,
            &keys,
            "0.24.0",
            "ahma-release-x.tar.gz",
            b"another archive",
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("does not verify"), "{err:#}");
    }

    #[test]
    fn a_release_must_verify_from_the_first_signed_one_on() {
        assert_eq!(requirement(None, "0.24.0"), Requirement::Inactive);
        let pins = Pins {
            keys: &[],
            required_from: "0.24.0",
        };
        assert_eq!(requirement(Some(pins), "0.23.9"), Requirement::Predates);
        assert_eq!(
            requirement(Some(pins), "0.24.0"),
            Requirement::Required(pins)
        );
        assert_eq!(
            requirement(Some(pins), "1.0.0"),
            Requirement::Required(pins)
        );
        assert_eq!(
            requirement(Some(pins), "not-a-version"),
            Requirement::Required(pins),
            "what cannot be compared is not exempt"
        );
    }

    /// Whatever is pinned in the source must be usable: a key that is not a
    /// well-formed ML-DSA-87 public key would refuse every release.
    #[test]
    fn the_pinned_keys_are_well_formed() {
        let Some(pins) = PINS else { return };
        assert!(
            !pins.keys.is_empty(),
            "active with no key refuses everything"
        );
        assert!(ahma_common::exe_identity::parse_semver(pins.required_from).is_some());
        for key in pins.keys {
            let bytes = hex_decode(key.public_key_hex).expect("hex");
            assert_eq!(
                bytes.len(),
                signature::ML_DSA_87_SIGNING.public_key_len(),
                "{}",
                key.id
            );
        }
    }

    #[test]
    fn the_latest_release_may_not_predate_the_signature() {
        let pins = Pins {
            keys: &[],
            required_from: "0.24.0",
        };
        latest_must_be_signed(None, "0.1.0").expect("inactive: nothing is required");
        latest_must_be_signed(Some(pins), "0.24.0").expect("the first signed release");
        latest_must_be_signed(Some(pins), "0.30.1").expect("a later one");
        let err = latest_must_be_signed(Some(pins), "0.23.9").unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("older than 0.24.0") && err.contains("`ahma update v0.23.9`"),
            "{err}"
        );
    }

    /// The release workflow's step: sign only with a pinned key, and fail the
    /// release rather than publish one that updaters would refuse.
    #[test]
    fn the_release_is_signed_only_by_a_pinned_key_and_fails_without_its_seed() {
        let text = manifest("0.24.0", &[("a", b"one")]);
        assert_eq!(
            sign_for_release(&text, Some(&SEED), None).unwrap(),
            None,
            "no key pinned: nothing is signed, seed or not"
        );
        assert_eq!(sign_for_release(&text, None, None).unwrap(), None);

        let keys: &'static [PinnedKey] =
            Box::leak(vec![pinned("2027a", &[8; 32]), pinned("2028a", &SEED)].into_boxed_slice());
        let pins = Pins {
            keys,
            required_from: "0.24.0",
        };
        let signature = sign_for_release(&text, Some(&SEED), Some(pins))
            .unwrap()
            .expect("signed");
        assert!(
            signature.contains("\nkey 2028a\n"),
            "names the seed's own key"
        );
        verify_signature(&text, &signature, keys).unwrap();

        let err = sign_for_release(&text, None, Some(pins)).unwrap_err();
        assert!(format!("{err:#}").contains("must be signed"), "{err:#}");
        let err = sign_for_release(&text, Some(&[9; 32]), Some(pins)).unwrap_err();
        assert!(format!("{err:#}").contains("do not match"), "{err:#}");
    }

    #[test]
    fn a_new_seed_goes_to_a_new_private_file_and_never_over_an_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seed");
        write_seed_file(&path, &SEED).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(hex_decode(written.trim()).unwrap(), SEED);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        assert!(
            write_seed_file(&path, &[1; 32]).is_err(),
            "never overwrites"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    }

    #[test]
    fn the_maintainer_commands_make_a_manifest_and_a_signature_that_verify() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ahma-release-x.tar.gz");
        let other = dir.path().join("ahma-release-y.zip");
        std::fs::write(&archive, b"archive").unwrap();
        std::fs::write(&other, b"zip").unwrap();
        let out = dir.path().join(MANIFEST_NAME);
        run_cli(ManifestCommand::Create {
            version: "0.24.0".into(),
            out: out.clone(),
            files: vec![archive, other],
        })
        .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let parsed = Manifest::parse(&text).unwrap();
        assert_eq!(parsed.version, "0.24.0");
        assert_eq!(
            parsed.digest_of("ahma-release-x.tar.gz"),
            Some(sha512_hex(b"archive").as_str())
        );
        assert_eq!(
            parsed.digest_of("ahma-release-y.zip"),
            Some(sha512_hex(b"zip").as_str())
        );

        let signature = sign(&text, "2027a", &SEED).unwrap();
        verify_file(
            &text,
            &signature,
            &[pinned("2027a", &SEED)],
            "0.24.0",
            "ahma-release-y.zip",
            b"zip",
        )
        .unwrap();

        assert!(
            create("0.24.0", &[dir.path().join("absent")]).is_err(),
            "a file that cannot be read is not left out"
        );
    }
}
