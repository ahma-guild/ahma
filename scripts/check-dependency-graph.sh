#!/bin/bash
# Dependency-graph invariants (SPEC R-CRYPTO.1, R-CRYPTO.2). No compile: `cargo tree`
# reads Cargo.lock only, so this runs in seconds and belongs in every gate (pre-push via
# check-guardrails.sh, and CI on every PR).
#
# Invariant 1: exactly one rustls crypto provider. `aws-lc-rs` is mandatory (rustls' default,
# and the only provider sigstore/tough accept), so every `ring` edge is a *second* provider:
# another native build script, another copy of every TLS primitive in every binary,
# and a `rustls::crypto` ambiguity to resolve by hand. `ring` also has no post-quantum
# algorithms, so a connection it serves can never use the hybrid key exchange. It only ever
# entered through defaults ahma chose (`rcgen`, `quinn`, `ureq` before 3.6), so it is kept
# out by feature and version selection, and this is what notices when a new dependency's
# defaults bring it back.
# Scope: the whole workspace, `xtask` included, on the platforms CI builds. Not
# `--target all`: quinn-proto has an unconditional wasm-only `ring` edge, which is also why
# `ring` still appears in Cargo.lock (the lock records every target's edges — grep it and
# you learn nothing; ask the resolver).
#
# Invariant 2: every `rustls` in the lock is at least 0.23.48. From that release the
# aws-lc-rs provider prefers the hybrid post-quantum key exchange (`X25519MLKEM768`)
# whatever cargo features are on, and ranks P-384 first among the classical groups. Before
# it, the preference hung on the `prefer-post-quantum` feature, which a dependency declaring
# `default-features = false` drops without a word.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# The first rustls release that prefers hybrid post-quantum key exchange unconditionally.
RUSTLS_FLOOR="0.23.48"

echo "=== Dependency graph: exactly one rustls crypto provider (aws-lc-rs, never ring) ==="
PLATFORMS=(
  aarch64-apple-darwin
  x86_64-unknown-linux-gnu
  aarch64-unknown-linux-gnu
  x86_64-pc-windows-msvc
)
tree() {
  local crate="$1" platform="$2"
  cargo tree --locked --workspace --target "$platform" -e normal,build --prefix none -i "$crate" 2>/dev/null || true
}
for platform in "${PLATFORMS[@]}"; do
  if ! tree aws-lc-rs "$platform" | grep -q '^aws-lc-rs '; then
    echo "FAIL aws-lc-rs is no longer in the compile graph for $platform; it is the workspace's rustls crypto provider."
    exit 1
  fi
  ring_path="$(tree ring "$platform")"
  if [[ -n "$ring_path" ]]; then
    echo "FAIL \`ring\` is back in the compile graph for $platform: a dependency's default features"
    echo "  enable a second rustls crypto provider. Find the edge with:"
    echo "    cargo tree --workspace --target $platform -e features -i ring"
    echo "  and disable that feature (see the quinn/rcgen notes in ahma_http_bridge/Cargo.toml)."
    echo "  Path:"
    while IFS= read -r line; do echo "    $line"; done <<< "$ring_path"
    exit 1
  fi
done
echo "OK single crypto provider (aws-lc-rs) on ${#PLATFORMS[@]} platforms"

echo "=== Dependency graph: rustls always prefers post-quantum key exchange (>= $RUSTLS_FLOOR) ==="
# Every `rustls` version the lock records, one per line.
rustls_versions="$(awk '$0 == "name = \"rustls\"" { getline; gsub(/version = |"/, ""); print }' Cargo.lock)"
if [[ -z "$rustls_versions" ]]; then
  echo "FAIL no \`rustls\` entry found in Cargo.lock; this check can no longer see the TLS stack."
  exit 1
fi
while IFS= read -r version; do
  lowest="$(printf '%s\n%s\n' "$RUSTLS_FLOOR" "$version" | sort -V | head -n 1)"
  if [[ "$lowest" != "$RUSTLS_FLOOR" ]]; then
    echo "FAIL Cargo.lock holds rustls $version, older than $RUSTLS_FLOOR. Before $RUSTLS_FLOOR the"
    echo "  hybrid post-quantum key exchange was preferred only with the \`prefer-post-quantum\`"
    echo "  feature on. Find what pins it with:"
    echo "    cargo tree --workspace -i rustls@$version"
    echo "  and update it:  cargo update -p rustls@$version"
    exit 1
  fi
done <<< "$rustls_versions"
echo "OK rustls $(echo "$rustls_versions" | paste -sd ' ' -) (floor $RUSTLS_FLOOR)"
