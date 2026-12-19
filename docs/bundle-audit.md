# Bundle Signing, Checksums, and Supply-Chain Audit

> **Experimental.**

`ahma bundle` provides three controls for MTDF `.json` tool directories:

1. **Post-quantum cryptographic signing (`keygen` / `public-key` / `sign` / `verify --public-key`)**: ML-DSA-87 detached signatures over a canonical SHA-512 manifest (`bundle.manifest` + `bundle.manifest.sig`), verified against an external operator public key. Optional load-time enforcement via `[tools] trusted_bundle_keys` (Security tier, user settings only).
2. **Static supply-chain audit (`audit`)**: heuristic checks for embedded secrets, prompt-injection markers, and missing `format: "path"` declarations.
3. **Unsigned corruption checksums (`checksum` / `verify`)**: SHA-256 `bundle.manifest.json` for detecting accidental download truncation or copy errors (explicitly **not** tamper-evidence).

## Why bundle signing and auditing?

MTDF tool definitions contain free-form `command` strings. Any attacker who can alter a `.json` file inside a shared bundle or an agent-writable `.ahma/` directory can redirect a tool name to an arbitrary command. Signing bundles with an ML-DSA-87 key that lives **outside** the bundle and configuring `tools.trusted_bundle_keys` prevents unsigned or tampered tool directories from loading.

Static auditing complements signing: a clean audit report means none of the heuristics matched, not that the bundle is safe. Always review what each tool's `command` does before signing or trusting it.

## Post-quantum signing (ML-DSA-87)

### 1. Generate a signing keypair

Store the 32-byte private seed **outside** any bundle directory and **outside** the workspace sandbox. `keygen` writes a new owner-only (`0600`) file and refuses to overwrite an existing file:

```bash
ahma bundle keygen --seed-out ~/.config/ahma/bundle-signing.seed \
  --public-key-out ~/.config/ahma/bundle-signing.pub
# Prints the hex ML-DSA-87 public key (2592 bytes / 5184 hex chars) and fingerprint.
# To reprint the public key later (reads the seed from standard input only):
ahma bundle public-key < ~/.config/ahma/bundle-signing.seed
```

### 2. Sign a bundle directory

`ahma bundle sign` reads the 32-byte hex seed from standard input only (never CLI arguments or environment variables) and zeroizes it in memory on drop:

```bash
ahma bundle sign /path/to/bundle-dir < ~/.config/ahma/bundle-signing.seed
# Optional single-word key identifier (defaults to the public key's 16-char fingerprint):
ahma bundle sign /path/to/bundle-dir --key-id team-2027 < ~/.config/ahma/bundle-signing.seed
# Writes:
#   /path/to/bundle-dir/bundle.manifest      (canonical sorted "<128-hex-sha512>  <filename>\n")
#   /path/to/bundle-dir/bundle.manifest.sig  (detached ML-DSA-87 signature)
```

Every `.json` tool file in the directory (excluding `bundle.manifest.json`) is hashed with SHA-512 and signed. Symlinks inside the bundle directory are refused.

### 3. Verify a signed bundle

```bash
ahma bundle verify /path/to/bundle-dir --public-key <hex-ml-dsa-87-pubkey>
# Or from a file stored outside the bundle directory:
ahma bundle verify /path/to/bundle-dir --public-key-file ~/.config/ahma/bundle-signing.pub
```

Verification checks:
- `--public-key-file` does not reside inside the bundle directory itself (a bundle cannot supply its own trust root).
- The ML-DSA-87 signature over `bundle.manifest` matches the supplied public key.
- Every `.json` file listed in `bundle.manifest` exists and its SHA-512 digest matches.
- No extra `.json` files were added after signing, and no listed files are symlinks.

### 4. Enforce signatures at load time (`tools.trusted_bundle_keys`)

Add one or more trusted hex ML-DSA-87 public keys to `~/.ahma/settings.toml` (Security tier — project `.ahma/settings.toml` cannot set or clear this key):

```toml
[tools]
trusted_bundle_keys = [
  "<hex-ml-dsa-87-public-key>",
]
```

Or pass `--trusted-bundle-key <hex>` on the CLI (repeatable).

When `tools.trusted_bundle_keys` is non-empty:
- Any `--tools-dir` containing `.json` tool files must carry a valid `bundle.manifest` + `bundle.manifest.sig` signed by a listed key, or server startup fails.
- Any client workspace `.ahma/` overlay containing `.json` tool files must also pass verification, or the workspace overlay is refused and skipped with a warning.
- Compiled-in bundles shipped inside the `ahma` binary are unaffected.

When `tools.trusted_bundle_keys` is empty (the default), unsigned directories continue to load as before.

## Auditing a bundle

```bash
ahma bundle audit /path/to/bundle-dir

# Exit non-zero on any finding (not just criticals):
ahma bundle audit /path/to/bundle-dir --strict
```

Example output:

```
Auditing bundle: /path/to/bundle-dir
Files checked: 3 | Findings: 2

[CRITICAL] bad-tool.json: Possible embedded secret matching prefix `sk-`
         Recommendation: Remove credentials from the bundle JSON.

[WARNING ] curl-tool.json: Path-like argument may be missing `format: "path"` — potential sandbox escape
         Recommendation: Add `"format": "path"` to all path-type arguments.

Error: Bundle audit found critical issues.
```

## Audit findings

| Severity | Trigger | Risk |
|----------|---------|------|
| `critical` | Embedded secret prefix (`sk-`, `AKIA`, `ghp_`, `glpat-`, `AIzaSy`, …) | Credential exfiltration |
| `critical` | Injection marker (e.g. `ignore previous`, `jailbreak`, `system:`, `assistant:`) in the top-level `description` | Agent manipulation |
| `warning` | File mentions a `path`/`file`/`dir` key but no `"format": "path"` anywhere (one warning per file) | Sandbox path escape |
| `warning` | Top-level `description` longer than 512 characters ("Unusually long description — possible prompt injection payload") | Possible injection payload |

## Unsigned corruption checksums

For non-adversarial corruption checks (without a keypair):

```bash
ahma bundle checksum /path/to/bundle-dir
# Creates: /path/to/bundle-dir/bundle.manifest.json

ahma bundle verify /path/to/bundle-dir
# PASS: every file the manifest lists is unchanged, and no other .json file is present
# FAIL: a listed file is missing or differs, or a .json file was added after checksumming
```

> **This is a corruption check, not a signature.**
>
> `bundle.manifest.json` is unsigned and lives *inside the bundle it describes*. Anyone who
> can change a bundle file can re-run `ahma bundle checksum` in the same motion,
> and `verify` without `--public-key` will report PASS. Use `ahma bundle sign` and
> `ahma bundle verify --public-key` (or `tools.trusted_bundle_keys`) for tamper-evidence.

## Programmatic use (`ahma_bundle` / `ahma_mcp`)

```rust
use ahma_mcp::bundle::{
    audit_bundle, generate_seed, public_key_hex, sign_bundle, verify_bundle_signature,
    BundleChecksummer, BundleVerifier,
};
use std::path::Path;

// Audit
let result = audit_bundle(Path::new("/path/to/bundle"))?;
if !result.passed {
    for f in &result.findings {
        eprintln!("[{:?}] {}: {}", f.severity, f.file, f.description);
    }
}

// Post-quantum ML-DSA-87 signing and verification
let seed = generate_seed()?;
let pubkey = public_key_hex(seed.as_slice())?;
sign_bundle(Path::new("/path/to/bundle"), seed.as_slice(), None)?;
let verified = verify_bundle_signature(
    Path::new("/path/to/bundle"),
    std::slice::from_ref(&pubkey),
)?;

// Unsigned SHA-256 corruption check only
BundleChecksummer::write_manifest(Path::new("/path/to/bundle"))?;
let ok = BundleVerifier::new().verify(Path::new("/path/to/bundle"))?;
```

## See also

- [docs/custom-tools.md](custom-tools.md) — authoring your own MTDF tool bundles
- [docs/settings.md](settings.md) — configuring `[tools] trusted_bundle_keys`
- [docs/crypto-posture.md](crypto-posture.md) — workspace cryptography posture
- [ahma_bundle/SPEC.md](../ahma_bundle/SPEC.md) — bundle audit and ML-DSA-87 signing requirements
- [SPEC.md §5](../SPEC.md) — MTDF schema and tool type reference
