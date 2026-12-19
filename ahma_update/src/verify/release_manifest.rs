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
use zeroize::Zeroizing;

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

/// A release key that was revoked after a leak or retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevokedKey {
    /// The key's id, as written on the `key <id>` line of a signature.
    pub id: &'static str,
    /// Why it was revoked, shown if a signature ever names it.
    pub reason: &'static str,
}

/// What this build requires of a release's second signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pins {
    /// The keys accepted. Two during a rotation, so releases signed with either verify.
    pub keys: &'static [PinnedKey],
    /// Keys explicitly revoked. A signature naming one is refused as compromised,
    /// never as an unknown rotated key.
    pub revoked: &'static [RevokedKey],
    /// The first release that carries the signature. Releases from this one on must
    /// verify; an older one, which a person can still ask for by tag, has none.
    pub required_from: &'static str,
}

/// The pins compiled into this build (`2027a`, required from `0.24.0`).
///
/// Custody, rotation and revocation are in `docs/release-signing.md`.
pub const PINS: Option<Pins> = Some(Pins {
    keys: &[PinnedKey {
        id: "2027a",
        public_key_hex: "c92b9cb76a5884ff03f3353357074da052cdaaccd25709fb49c79487c56b742226a0e107deb27c6095f534d37c19cb18760b571a7152eb36824797724b4b34d2a4bb190355649b8acbd9809a2c43f0b863a2254b368bd6717b18a8e1ca8168578b75b0ef4043d322525568f68d8f86dc825381acdb797c246dd454cfdee3ab092b9cb4fc9dab271d7add1a547c5b8e4a675bbd0cc87baef3ba45fc3466ddc0d9b9ecba3ccd89abc64018c4af1df1b240b634c01aacb8440132d3eb1c241fb9eca5d6d451e3eaf2ab287c2ccc6d1170f1c01d1eee9e9e2ed982f0accc432b2682b502e9086c872452a6d78319925fc598566451782e4391fde0826fa7a923cdef6ead6e13e886e0fed9c157290a31ab8ecc1e65cd33ba6892d6698c94ee6db6583ff7a341b893c0cf82e551bb796a8bbdfa9de29278c2b2fa9ab3d71069639fa42910f5af0b3b54f4ae4f29a9290a28e3079f724c2b2371fcd6397b0938c466bf5fb4508b88d1b2d2fb22c46d5a02a3f341bf09e6c1d5f6adf00eb84f5dc7a560b484ab78765fd77c6bc107bd4410ace2a79e4ceed94c2d409becca10b21b619a23eb12eaeb03258313a2d7001682f56b933eaa11b8064188b056f51d8126fb6935c4b942358928e20a4df818ed007c6abca4b2151fa17d8363d69965f973855aecba50195408b3a1e4c4f58d4217f8fd712fe9d9394f4713a1dab9d991d1c7352c19ffe8fbf95e6f945bbd323697340ef0762b4a62e8561fc5a27fe4b5d4eddd4a40c289a89624959d982820294c0443fcf5a88eab4d673f9ecbe2a58a135d8c14374685ea491ae2a527cc1926b457e4d5862a54425b286beae7083a0cf9e4183fc4aa1352cb7e23ac50af52116dc36a26900ed10766db3e14c7ab7e18232beac19bfe3b1694c2144fa69f77defcd4b1805f153fe2c43f2044beead2582c8d4a9b00ea12edf9f609d84735a97ffc47e950e212b9294d5d68d8757f9697c2a872a230e87256c6c7f7f9976602b7766334783c57a9f82cad5aa727dd2da9b207802c9fd0650c5efc4b009ae1b4a38f5919056c9af28c757b1a900015112cff19cff1bb5648aa0239b79c23205807ed7e0c64951d204bf92c34460351cf1c3b80576c3269a9ddb7ecff9588faa546fed99da0847fbbf12b8fb8d283e9ab2f3d5b7e59b3fcf4ec4218470e5cbbdba26cde81337701587a06c94760afc97d1831e005cb22f35c2acf7d68778fb167935218052c1e2a91a772a3baa0f9f5c35af1fc7327ed2751ba85f1c0c505f5c702d4ff271e1735403ad6faaa1ed23f2cd26ee0245703703f7efc59c737929db14287c2e33f6b1689c1effdd4d37c60cc4b697be7e2743b9ace1b47a8cea176dafb1dee2559243a1789f67554a3a33eb81135fb1dfb63fbfb53322748fb7c522f3829db8bea87351cb194bdead70c0450c29e73d38045782a785d4aaf76b40354607fc15c2a4cc296c0eebc9b4ceae3f6120ebb4bda4a662464f9c0496cce73105f67334adccc8f39a1f856ecf611aa59524df2d8764bda2ee6fccee45c174b24610251d941b8d46b3fd47c6297dac3e101e07701a01ebbdd002798629e5c2815447cb7ce1023f51828a0acaf714122076af0aa332c9d45ab95a2b50864d9720527e0b3ffa0c8ec75c4dcd36d59b6fa741ccb1e575be70c404820c5fe672a5f977d904b8b42a59d13db76616ce5f3f769c15584a45d5c0fc98cd2ecaa09cd042831e0b40a66998ff1929a906305d8e402dd5414cdaa6a42e6f6a9dcea7a659a4c5a12463ec0433cbc39cc609a79b6f3995dad1ff565cf6e126817bbf0442cbf3e43c2fe43a1986ce348aa3e0f6bed5c8b05fcc29c57694404b774a58f888b5152b91115b3ec8521a8605e1fca4960e4a9ea35570cafd8a8f8dec05acf328fcd559c99a5e4afa1f25221c486c5a8be2ff6d21ee67dbcc8ae539adcad501895ac87fd4f7fb60ceb7fda7d6369853020b43853a144c8608f111a624f6453037afe3e3e6d6f8c414a5a0086c0bb3821873a3bb39588ed63466adc959093fb05bf1a18839f69d192b445633ffcfdd867e7e84305b654643d2a9858055677d2e5a3abe06ed9bbc63b9912ca2d8fa78d3559afd8350456b218d427b8a9576f1bb6500ef1f95e3f21b67151caf1cd67ed8425484cfa151fdafc0075e76be2468d33c1f5342ab71d08e9bd3ada6106c67a3efadd657db885411c7cd8649b2401f1b60e496d63331107e7ecd8d874f40ad71e1e79138a3d6bd569ab51a28bffe29f4ade4a7cd835a0a48a9c903808bd9acf381e7f29bffa67bf286ef19364a6e531cdd84392966a251bd1d63aab6f8ecfe4a2dcd84d6c0e8878f5ae80126e1eb23eeb6433cdf462256d1ea01e4be4c68afb9273b6bb73e5c44f920cb36e2ac3dfef8be07c45fc72636d828882885428ce6302ac4cf033fcd1807d9824152d538ba8026f83a1d05f14104f3a704ef94f04b05020582c8485c015edced54231618747d9131c4aaa635b0fa74a7fc9bcf2a8d4bdc327ae35817066257533a46e5d3c4774e822be49b1477a211375a483b49c66f412588f1015eccf2a02ddb03974307070ba22c83b007ae9ee3b7076260941803a22c235afee99e6aabc2d2bed64c957ab90ac7845ec538b7321ea440e0cb66d5c24653cfce0d7937b4890ab2ed10333f3805dc24ab08e4af5bcd327cd8d52fc051eb2ed4ff8bd4890c3d51b9fae71caad4e81e6901f04329f6886658760dc722c51e258e11f76ef6b3205e9ca56e239229f6315b982abed6631b1393bf6307cca7ebf5b32908207e3bba45ca33c73db8313250c49325b582b8cd9a259754b47b0bace73d2784eaea03ade6a2338355a7fc50c8ed25b8a9ca35feb8ab1cfe543c0b7e7d980809555fcb8690c9d6f5497f84deac333660103ce5a80d5658759d41d5920e79e5c7bad1c6d81c4a3dd358f5bf464a82175eed41b643976eeea1517a1e663d33345cdaa6712f1da702d33732d5645f0fa64939297f8f67e693c89ba547f642363fe466f6119cab3c0ec81c34737480099be4732e74e6d668874a742f946345bf69f2fb73f4dbec519c91f68cce8e3b9aa6014c09edd8d724daae55133d0677feb17437763526fa517b456193dbc888ffd036e8a65ea40d5a359187a156c6753a8c2eb0483e4d2806a692ca38505516ade9c48bfc5d79bab6f39d025dd0a3f5369ea82fab6b76ba118c31c3e46a6ae876f0cc5201e74c0885aa1865964ed53072f8c049760ce7f5623c8c17a9109ece8145807bd3795c937917d48dcec8a3c9a31d957629492f111d5db3dc592f95400e6d47631f4d7e14bec04bc4213815fcd2b15d313a1124123bad3af2afd05a91c3ef132e54c1ca11a0a3506ad0252e9cc92281503a709ae7b2be5144315efdc0ce0e635b7a00e07b605b9540c995d2da8ebaba3cfb6d13fd1d37c3ce4ab6612107f719a974555cbfe9534798a0c7c94aa70a806deec71b9e058efc37964a88d09969a407a504f9e317dd7b0ee532dde7de7da538ec66e19f79117e6ab372e2b932a38a6735d9f0de39f01351f30dac0edd9f7ae1c57b3b06ae467d6a98bb7a9ff43fac7813ad39ef3b083676326d17e69ee1577fc1e1651162ecd423e7ff93582dbed783f92e91259ec5c603e643f1b060283d22f",
    }],
    revoked: &[],
    required_from: "0.24.0",
});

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

/// A new signing seed: 32 random bytes, the whole private key, zeroized on drop.
pub fn generate_seed() -> Result<Zeroizing<[u8; 32]>> {
    let mut seed = Zeroizing::new([0u8; 32]);
    aws_lc_rs::rand::fill(seed.as_mut()).map_err(|_| anyhow!("the system random source failed"))?;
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

fn parse_signature_envelope(signature_text: &str) -> Result<(&str, Vec<u8>)> {
    let mut lines = signature_text.lines();
    if lines.next() != Some(SIGNATURE_HEADER) {
        bail!("not a release signature: the first line is not `{SIGNATURE_HEADER}`");
    }
    let key_id = lines
        .next()
        .and_then(|l| l.strip_prefix("key "))
        .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
        .context("the release signature names no key")?;
    let sig = lines
        .next()
        .and_then(|l| base64::engine::general_purpose::STANDARD.decode(l).ok())
        .context("the release signature is not base64")?;
    if lines.next().is_some() {
        bail!("unexpected text after the release signature");
    }
    Ok((key_id, sig))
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
    verify_signature_returning_key(manifest_text, signature_text, keys, &[]).map(|_| ())
}

/// Check `signature_text` over `manifest_text` against `pins`, checking `pins.revoked`
/// before `pins.keys` and returning the verified `key_id`.
pub fn verify_signature_with_pins(
    manifest_text: &str,
    signature_text: &str,
    pins: Pins,
) -> Result<String> {
    verify_signature_returning_key(manifest_text, signature_text, pins.keys, pins.revoked)
}

fn verify_signature_returning_key(
    manifest_text: &str,
    signature_text: &str,
    keys: &[PinnedKey],
    revoked: &[RevokedKey],
) -> Result<String> {
    let (key_id, sig) = parse_signature_envelope(signature_text)?;
    if let Some(rev) = revoked.iter().find(|r| r.id == key_id) {
        bail!(
            "SECURITY ERROR: the release is signed with revoked key `{key_id}` ({}). \
             Refusing to trust or install this artifact.",
            rev.reason
        );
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
        })?;
    Ok(key_id.to_string())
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
    verify_parsed_manifest_entry(manifest_text, version, file_name, file)
}

/// [`verify_file`] against [`Pins`] (enforcing `pins.revoked` as well as `pins.keys`),
/// returning the `key_id` that signed the manifest.
pub fn verify_file_with_pins(
    manifest_text: &str,
    signature_text: &str,
    pins: Pins,
    version: &str,
    file_name: &str,
    file: &[u8],
) -> Result<String> {
    let key_id = verify_signature_with_pins(manifest_text, signature_text, pins)?;
    verify_parsed_manifest_entry(manifest_text, version, file_name, file)?;
    Ok(key_id)
}

fn verify_parsed_manifest_entry(
    manifest_text: &str,
    version: &str,
    file_name: &str,
    file: &[u8],
) -> Result<()> {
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

/// Verify a signed manifest and check every file in `files` against its SHA-512 entry.
/// Returns the manifest's release version.
pub fn verify_checked_files(
    manifest_text: &str,
    signature_text: &str,
    pins: Pins,
    files: &[std::path::PathBuf],
) -> Result<String> {
    verify_signature_with_pins(manifest_text, signature_text, pins)?;
    let manifest = Manifest::parse(manifest_text)?;
    for file in files {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} has no file name", file.display()))?;
        let bytes =
            std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        let expected = manifest
            .digest_of(name)
            .with_context(|| format!("the signed release manifest does not list {name}"))?;
        let actual = sha512_hex(&bytes);
        if actual != expected {
            bail!("SHA-512 mismatch for {name}: the signed manifest says {expected}, got {actual}");
        }
    }
    Ok(manifest.version)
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
    if let Some(rev) = pins.revoked.iter().find(|r| r.id == key.id) {
        bail!(
            "refusing to sign: key `{}` is listed as revoked ({})",
            key.id,
            rev.reason
        );
    }
    let signature = sign(manifest_text, key.id, seed)?;
    verify_signature_with_pins(manifest_text, &signature, pins)?;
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
    /// Check a manifest and its signature against the keys pinned in this build, and optionally verify local files against the manifest's SHA-512 entries.
    Check {
        manifest: std::path::PathBuf,
        signature: std::path::PathBuf,
        /// Optional release files to hash and compare against the signed manifest.
        files: Vec<std::path::PathBuf>,
    },
}

/// The seed on standard input, in hex; `None` when nothing was given.
/// Zeroized in memory on drop (SPEC R-SIGN.6).
fn seed_from_stdin() -> Result<Option<Zeroizing<Vec<u8>>>> {
    let text =
        Zeroizing::new(std::io::read_to_string(std::io::stdin()).context("cannot read the seed")?);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    hex_decode(trimmed)
        .map(|bytes| Some(Zeroizing::new(bytes)))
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
    let encoded = Zeroizing::new(hex_encode(seed));
    writeln!(file, "{}", encoded.as_str())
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
            write_seed_file(&seed_out, seed.as_ref())?;
            println!(
                "The seed (the private key) is in {}. Store it as the release secret and \
                 in one offline place, then delete this file. Never commit it.",
                seed_out.display()
            );
            println!("The public key, to pin in ahma_update/src/verify/release_manifest.rs:");
            println!("{}", public_key_hex(seed.as_ref())?);
            Ok(())
        }
        ManifestCommand::PublicKey => {
            let seed = seed_from_stdin()?.context("no seed on standard input")?;
            println!("{}", public_key_hex(seed.as_slice())?);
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
            match sign_for_release(&text, seed.as_deref().map(Vec::as_slice), PINS)? {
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
            files,
        } => {
            let pins = PINS.context("no release key is pinned in this build")?;
            let text = std::fs::read_to_string(&manifest)
                .with_context(|| format!("cannot read {}", manifest.display()))?;
            let sig = std::fs::read_to_string(&signature)
                .with_context(|| format!("cannot read {}", signature.display()))?;
            let version = verify_checked_files(&text, &sig, pins, &files)?;
            if files.is_empty() {
                println!("The manifest for ahma {version} is signed by a pinned key.");
            } else {
                println!(
                    "The manifest for ahma {version} is signed by a pinned key, and all {} file(s) match its SHA-512 digests.",
                    files.len()
                );
            }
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
            revoked: &[],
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
            assert!(
                pins.revoked.iter().all(|r| r.id != key.id),
                "pinned key `{}` must not also appear in `revoked`",
                key.id
            );
        }
    }

    #[test]
    fn the_latest_release_may_not_predate_the_signature() {
        let pins = Pins {
            keys: &[],
            revoked: &[],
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
            revoked: &[],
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

    #[test]
    fn a_revoked_key_is_refused_with_a_compromised_key_warning_and_never_signed_with() {
        let text = manifest("0.24.0", &[("a.tar.gz", b"archive")]);
        let signature = sign(&text, "2027a", &SEED).unwrap();
        let active: &'static [PinnedKey] =
            Box::leak(vec![pinned("2027b", &[8; 32])].into_boxed_slice());
        let revoked: &'static [RevokedKey] = Box::leak(
            vec![RevokedKey {
                id: "2027a",
                reason: "seed rotated out after incident drill",
            }]
            .into_boxed_slice(),
        );
        let pins = Pins {
            keys: active,
            revoked,
            required_from: "0.24.0",
        };

        let err = verify_signature_with_pins(&text, &signature, pins).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("revoked"), "must state revoked: {msg}");
        assert!(
            msg.contains("seed rotated out after incident drill"),
            "must include revocation reason: {msg}"
        );
        assert!(
            !msg.contains("install script"),
            "must never suggest running the install script for a revoked key: {msg}"
        );

        // Even if a revoked key accidentally remained in `keys`, revocation wins for both verify and sign.
        let misconfigured_keys: &'static [PinnedKey] =
            Box::leak(vec![pinned("2027a", &SEED), pinned("2027b", &[8; 32])].into_boxed_slice());
        let misconfigured = Pins {
            keys: misconfigured_keys,
            revoked,
            required_from: "0.24.0",
        };
        assert!(verify_signature_with_pins(&text, &signature, misconfigured).is_err());
        let sign_err = sign_for_release(&text, Some(&SEED), Some(misconfigured)).unwrap_err();
        assert!(format!("{sign_err:#}").contains("revoked"), "{sign_err:#}");
    }

    #[test]
    fn check_command_verifies_local_files_against_the_signed_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ahma-release-x.tar.gz");
        let raw_bin = dir.path().join("ahma-x");
        std::fs::write(&archive, b"archive-bytes").unwrap();
        std::fs::write(&raw_bin, b"raw-binary-bytes").unwrap();
        let manifest_path = dir.path().join(MANIFEST_NAME);
        run_cli(ManifestCommand::Create {
            version: "0.24.0".into(),
            out: manifest_path.clone(),
            files: vec![archive.clone(), raw_bin.clone()],
        })
        .unwrap();
        let manifest_text = std::fs::read_to_string(&manifest_path).unwrap();
        let sig_text = sign(&manifest_text, "2027a", &SEED).unwrap();
        let pins = Pins {
            keys: Box::leak(vec![pinned("2027a", &SEED)].into_boxed_slice()),
            revoked: &[],
            required_from: "0.24.0",
        };

        verify_checked_files(
            &manifest_text,
            &sig_text,
            pins,
            &[archive.clone(), raw_bin.clone()],
        )
        .expect("both files match");

        std::fs::write(&raw_bin, b"tampered-binary-bytes").unwrap();
        let err = verify_checked_files(&manifest_text, &sig_text, pins, &[raw_bin]).unwrap_err();
        assert!(format!("{err:#}").contains("SHA-512 mismatch"), "{err:#}");
    }
}
