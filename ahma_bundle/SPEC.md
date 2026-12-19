# ahma_bundle Crate Specification

* **Status**: Approved (Experimental feature)
* **License**: MIT OR Apache-2.0
* **Depends on**: `ahma_common`, `aws-lc-rs`, `sha2`, `base64`, `zeroize`
* **Used by**: `ahma_mcp` (`ahma bundle audit|checksum|keygen|public-key|sign|verify`, and optional load-time trust gate via `tools.trusted_bundle_keys` / `--trusted-bundle-key`, re-exported as `ahma_mcp::bundle`)

## 1. User Story / Problem Statement

*As someone about to load a third-party MTDF bundle, I want to audit what its tools would
actually do and verify a post-quantum detached cryptographic signature over its definitions
before ahma runs them, because loading a bundle lets its author choose the commands ahma
executes.*

## 2. Acceptance Criteria

- `audit_bundle` scans every `*.json` tool definition in a directory and reports findings
  by severity: embedded secrets, prompt-injection text and over-long text in the top-level
  `description`, and a file that names a path-like key with no `format: "path"` anywhere.
  `--strict` fails the audit on any finding. Still open: injection text in `hints` and
  exfiltration-shaped command patterns are not checked.
- **Corruption-only checksum (`ahma bundle checksum`, `ahma bundle verify` without a key)**:
  `BundleChecksummer` writes an unsigned SHA-256 `bundle.manifest.json`; `BundleVerifier`
  re-hashes the listed files and fails on any missing, changed, or unlisted `.json` file.
  The checksum detects **corruption only**; it is not a signature, has no `sign` alias, and
  every surface states that anyone who can edit a bundle file can regenerate
  `bundle.manifest.json`.
- **Post-quantum detached signing (`ahma bundle keygen`, `public-key`, `sign`, `verify --public-key / --public-key-file`)**:
  - Uses **ML-DSA-87** (via `aws-lc-rs`, root SPEC R-CRYPTO.1) over a canonical, sorted
    **SHA-512** manifest (`bundle.manifest`, header `ahma-bundle-manifest v1`) and detached
    signature (`bundle.manifest.sig`, header `ahma-bundle-signature v1 ML-DSA-87`).
  - Private keys are 32-byte seeds read from standard input only (`sign`, `public-key`) or
    written to a new `0600` owner-only file (`keygen --seed-out`), never accepted as CLI
    arguments or environment variables, and zeroized in memory on drop (`zeroize`).
  - Verification requires an externally supplied ML-DSA-87 public key (`--public-key <hex>`
    or `--public-key-file <path>`, refusing a key file located inside the bundle directory
    itself so a bundle cannot supply its own trust root). Symlinks, missing/modified files,
    extra `.json` files added after signing, and any unexpected manifest/signature lines are
    refused.
- **Optional load-time trust gate (`tools.trusted_bundle_keys` / `--trusted-bundle-key`)**:
  - `tools.trusted_bundle_keys` in `~/.ahma/settings.toml` is **Security tier** (ignored in a
    repository's `.ahma/settings.toml`).
  - When empty (default), tool directories load without requiring a signature.
  - When non-empty, external tool directories (`--tools-dir` and workspace `.ahma/` overlays)
    **must** pass ML-DSA-87 verification (`bundle.manifest` + `bundle.manifest.sig`) under at
    least one configured public key before any `.json` tool definition in that directory is
    loaded; built-in compiled-in bundles are unaffected.

## 3. Non-Functional Requirements

- Pure file and cryptographic inspection: auditing, signing, and verifying never execute a tool.
- Single crypto provider (`aws-lc-rs`, root SPEC R-CRYPTO.1).

## 4. Out of Scope

- Remote key rings, CA hierarchies, or trusted bundle registries.
