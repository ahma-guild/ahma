//! # Bundle Supply-Chain Audit, Content Checksums, and Post-Quantum Signing
//!
//! A bundle is a directory of MTDF `*.json` tool definitions. Loading one means
//! letting somebody else define the commands ahma will run:
//!
//! - [`audit_bundle`] statically scans `*.json` files for embedded secrets,
//!   prompt-injection payloads in `description`, and path arguments missing
//!   `format: "path"`.
//! - [`checksum::BundleChecksummer`] / [`BundleVerifier`] maintain an unsigned
//!   SHA-256 `bundle.manifest.json` that detects accidental **corruption only**
//!   (it is not a signature).
//! - [`signing`] provides **post-quantum ML-DSA-87 detached signing and
//!   verification** over a canonical sorted SHA-512 `bundle.manifest` +
//!   `bundle.manifest.sig` (`ahma_bundle/SPEC.md`), verified against an
//!   external public key that cannot reside inside the bundle directory.

pub mod checksum;
pub mod signing;

pub use checksum::{
    BundleAuditResult, BundleAuditSeverity, BundleChecksummer, BundleVerifier, audit_bundle,
};
pub use signing::{
    BundleManifest, SIGNATURE_FILE_NAME, SIGNED_MANIFEST_NAME, SignedBundleSummary, VerifiedBundle,
    generate_seed, has_tool_json_files, key_fingerprint, load_external_public_key,
    parse_public_key_hex, public_key_hex, read_seed_from_reader, sign_bundle,
    verify_bundle_signature, write_seed_file,
};
