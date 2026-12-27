# Release Trust Model — SLSA Level 3 via Sigstore

Ahma releases are verified using **GitHub Build Provenance Attestations** backed by
[Sigstore](https://sigstore.dev). For provenance there is no private key to manage, no
secret to rotate, and no embedded public key.

Sigstore is classical cryptography throughout. From v0.24.0 on, `ahma update` and
`ahma verify` therefore also require a
[second signature of a different family](#a-second-signature-ml-dsa-87) (ML-DSA-87 over
SHA-512 digests), verified against a public key pinned in `ahma`.

## Trust model

```
ahma-guild/ahma main branch
        │
        ▼
GitHub Actions: build.yml
        │
        ├──► Release binary / archive
        │
        └──► actions/attest-build-provenance@v2
                │
                ▼
        Sigstore bundle:
          - Ephemeral X.509 cert from Fulcio CA
            (bound to this repo's GitHub OIDC identity)
          - Rekor transparency log entry
                │
                ▼
        ahma_update::verify::verify_artifact(path)
          (single Rust implementation used by ahma verify and ahma update,
           built directly on the `sigstore` crate)
```

Every release archive and raw binary is attested by `actions/attest-build-provenance`.
The attestation is:

- **Keyless**: signed by an ephemeral X.509 certificate from Sigstore's Fulcio CA. The
  certificate is valid for ~10 minutes, exists only for the duration of the workflow run,
  and is cryptographically bound to the workflow's GitHub Actions OIDC identity
  (`ahma-guild/ahma`, `refs/heads/main`). There is no private key to leak or rotate.
- **Transparency-logged**: every attestation is recorded in Sigstore's Rekor append-only
  log. Anyone can audit it independently.
- **Verifiable by standard tooling**: `gh attestation verify`, `cosign verify-attestation`,
  or any Sigstore-compatible client.

## What is attested

Every release from v0.10.0 onwards attests:
- `ahma-release-{platform}.tar.gz` — the release archive (Linux/macOS)
- `ahma-release-{platform}.zip` — the release archive (Windows)
- `dist/ahma` / `dist/ahma.exe` — the raw binary extracted from the archive

Attestations are stored in GitHub's Attestation API, queryable by artifact SHA-256.

## How `ahma update` and `ahma verify` work

The single Rust verification module is `ahma_update/src/verify.rs`.
It is called from three places:

1. **`ahma verify <path>`** — explicit CLI verification of any file.
2. **`ahma verify --self`** — verifies the running binary; the install scripts run it
   on the staged binary before it takes the install path. On macOS an installed binary
   may have been re-signed after verification; see
   [macOS: signing at install](#macos-signing-at-install-and-ahma-verify---self).
3. **`ahma update`** — verifies each downloaded archive before installing.

The verification flow:
1. Compute the artifact's SHA-256 digest.
2. Call the GitHub Attestation API:
   `GET /repos/ahma-guild/ahma/attestations/sha256:{digest}`
3. For each Sigstore bundle returned, require the signed in-toto statement to list
   that digest among its subjects. (A release attests the archive **and** the raw
   binary in one statement, so `ahma verify --self` matches a later subject than
   `ahma update` does. Both are accepted; a bundle for some other artifact is
   rejected here, before any network round trip to the trust root.)
4. Verify the bundle against the public-good Sigstore trust root, fetched over TUF:
   the signing certificate must chain to a Fulcio CA, its embedded Signed
   Certificate Timestamp must verify against the CT-log keys, and the DSSE
   signature must verify over the envelope's pre-authentication encoding.
5. Enforce the identity policy (SPEC R-SIGN.7) — all four of:
   - OIDC issuer (Fulcio OID `…57264.1.1`) is `https://token.actions.githubusercontent.com`,
   - the repository's id at GitHub (OID `…57264.1.15`) is `1357515553`,
   - the id of the organization that owns it (OID `…57264.1.17`) is `325028426`,
   - the workflow repository (OID `…57264.1.5`) is `ahma-guild/ahma` or the former
     `ahma-labs/ahma`, and the certificate SAN (`build_signer_uri`) is under
     `https://github.com/` and that same name.

   The ids survive a rename and GitHub never gives them out again, so a release made
   under the former name still verifies, and someone who registers that name cannot
   sign for ahma.
6. Bind the Rekor transparency-log entry to the bundle: it must record this payload
   hash, this signature and this signing certificate, and its `integratedTime` must
   fall inside the certificate's ~10-minute validity window.

Any one attestation satisfying all of the above verifies the artifact; if none does,
the error lists why each was rejected.

### Implementation notes

Verification is implemented on the [`sigstore`](https://crates.io/crates/sigstore)
crate (0.14) directly — `sigstore::bundle::verify::Verifier` plus the policy types in
`sigstore::bundle::verify::policy`. There is no wrapper crate: the previous
`sigstore-verification` dependency was removed in v0.19.8, which also removed
`oci-client`, `json-syntax`, an extra `syn` major and two `deny.toml` advisory
exceptions (see [security-advisories.md](security-advisories.md) and
[build-and-test-performance.md](build-and-test-performance.md)).

Two checks are performed by `ahma_update` rather than by `sigstore`, because
`sigstore` 0.14 cannot complete them for GitHub-issued bundles — the subject binding
(step 3), because `sigstore` inspects only `subject[0]`, and the transparency-log
binding (step 6), because `sigstore` recomputes Rekor's `envelopeHash` by
re-serialising the parsed envelope, which does not round-trip. `ahma_update/src/verify.rs`
documents exactly which upstream error is tolerated, and what it re-establishes
before doing so. Both replacements are stricter than the checks they stand in for.

## A second signature: ML-DSA-87

Status: **active, required from v0.24.0** (pinned key `2027a`). Every release from
v0.24.0 on carries `RELEASE-MANIFEST` and `RELEASE-MANIFEST.sig`, and both `ahma update`
and `ahma verify` require the ML-DSA-87 signature in addition to the Sigstore
attestation. SPEC R-SIGN.6.

**Why.** Everything above rests on ECDSA P-256 and SHA-256: Fulcio's certificates, Rekor's
log, the certificate-transparency log. In December 2026 the NSA advised replacing P-256 and
moving software signing to ML-DSA-87. A break of that one family, by a quantum computer or
by mathematics, would let a forged release pass every check on this page. A second
signature made with lattice-based ML-DSA-87, over SHA-512 digests, means a forger has to
break two unrelated families. Neither check replaces the other: both must pass.

**What a release carries.**

| File | What it is |
|---|---|
| `RELEASE-MANIFEST` | Plain text: the release version and the SHA-512 of every release archive and raw binary |
| `RELEASE-MANIFEST.sig` | An ML-DSA-87 signature over the manifest's bytes, naming the key that made it |

```text
ahma-release-manifest v1
version 0.24.0
sha512 3c9909afec25354d…  ahma-release-linux-x86_64.tar.gz
sha512 b7f783baed8297f0…  ahma-release-darwin-arm64.tar.gz
sha512 9f86d081884c7d65…  ahma-linux-x86_64
sha512 4dff4ea340f0a823…  ahma-darwin-arm64
```

**What `ahma update` and `ahma verify` check**, after the attestation has passed:

1. The signature verifies under a non-revoked public key compiled into the running `ahma`.
2. The manifest's `version` matches the release being installed or verified (`ahma verify`
   resolves the release tag from the attestation's `gitCommit` against GitHub's tags, and
   `ahma verify --self` also checks that it matches the running binary's own version). An
   older release, honestly signed, cannot be served under a newer tag.
3. The manifest records the SHA-512 of the archive (`ahma-release-{platform}.tar.gz`/`.zip`)
   or raw binary (`ahma-{platform}`/`.exe`) being verified.

A release that must be signed and is missing either file is refused. So is a manifest or
signature containing any line this version does not write.

**Which releases must be signed, and anti-rollback.** Every release from v0.24.0 on. An
older release has no signature; you can still install or verify one by tag (`ahma update
v0.20.0`), and `ahma` says it was verified by its attestation alone. The release GitHub
reports as *latest* may not be older than v0.24.0, and `ahma update` on *latest* (without
`--force`) also refuses any version older than the currently installed `ahma`.

**What it does not cover.** First-time bootstrap installs (`scripts/install.sh` and
`install.ps1`) run the downloaded binary's own `ahma verify --self`: although that checks
both the attestation and `RELEASE-MANIFEST.sig`, the binary being checked is the checker,
so first-time trust still rests on the bootstrap download (TOFU). It gives independent
two-family protection on every update from v0.24.0 onward, and whenever an already-trusted
`ahma` runs `ahma verify <downloaded-file>`.

**Check a release yourself**, offline once downloaded, with an `ahma` that has the key pinned:

```bash
gh release download v0.24.0 --repo ahma-guild/ahma -p 'RELEASE-MANIFEST*' -p 'ahma-release-linux-x86_64.tar.gz'
ahma release-manifest check RELEASE-MANIFEST RELEASE-MANIFEST.sig ahma-release-linux-x86_64.tar.gz
```

### The key, and who holds it

This is the one long-lived secret in the release process. A keyless design cannot provide
it: each build would need a secret that the next build's verifier already trusts.

- **The private key is a 32-byte seed.** It lives in two places: the repository secret
  `RELEASE_SIGNING_SEED`, which only the isolated signing step of the publish job on
  `main` reads, and one offline copy the maintainer keeps. Never in the repository, a
  chat, or a shell history.
- **`ahma` reads the seed from standard input only, and zeroizes it in memory on drop.**
  It is never an argument, which would show in the process list, and never an `AHMA_*`
  environment variable. In CI, manifest creation runs without the secret and cross-checks
  every digest with host `sha512sum`, while `release-manifest sign` runs inside a
  network-isolated Linux namespace (`unshare --net`) with an empty environment (`env -i`).
- **The public key is in the source**, in `ahma_update/src/verify/release_manifest.rs`,
  with a short id such as `2027a` and the first version that must be signed.
- **Whoever holds the seed can sign a manifest.** That alone installs nothing: the forged
  archive must also pass the Sigstore check, which needs this repository's workflow
  identity. The seed is still to be guarded as if it were enough.

### Turning on the second signature

1. Make the key, on a machine you trust:

   ```bash
   ahma release-manifest keygen --seed-out ./release-seed
   ```

   The seed goes to `./release-seed`, readable only by you. The public key is printed.
2. Store the seed as the release secret, and copy it to one offline place:

   ```bash
   gh secret set RELEASE_SIGNING_SEED --repo ahma-guild/ahma < ./release-seed
   ```
3. Pin the public key. In `ahma_update/src/verify/release_manifest.rs`, set `PINS` to the
   printed key, an id, and `required_from`: the version of the release that will ship
   this change.
4. Delete `./release-seed` once the offline copy is made.
5. Land that change and release it. The publish job signs the manifest and checks the
   signature against the pin. With a key pinned, a missing secret or one that does not
   match the pin fails the release before anything is published.

From that release on, every `ahma update` requires the second signature.

### Rotation

Rotate when the maintainer changes, on a schedule you choose, or at any doubt about the
seed.

1. Make a new key as above, with a new id.
2. Pin it **beside** the old one, and replace the secret with the new seed. Releases are
   now signed with the new key. An `ahma` that knows both keys updates as before.
3. An `ahma` old enough to know only the old key refuses the new releases and names the
   key it does not know. The way forward for that machine is the install script.
   To keep such machines updating, wait to rotate until they have had time to update to a
   release that pins both keys.
4. Remove the old key from the pins once no supported release needs it.

To confirm a stored seed still matches a pin:

```bash
ahma release-manifest public-key < ./release-seed
```

### If the seed leaks

1. Rotate at once: new key pinned in `PINS.keys`, old key moved to `PINS.revoked` (with a
   short reason), secret replaced, release.
2. Every `ahma` built from then on refuses anything signed with the revoked key with an
   explicit compromised-key warning (never advising the install script).
3. An `ahma` that still pins the old key would accept its signature, but the forged
   archive must also pass the Sigstore check (and `ahma update` refuses downgrades to
   older versions). Say so in the release notes and ask users to update.

## macOS: signing at install, and `ahma verify --self`

On macOS, after the release has passed attestation verification, `scripts/install.sh` and
`ahma update` decide whether to keep the binary's signature (SPEC R-SIGN.1):

| Release binary's signature | What the installer does |
|---|---|
| Passes `codesign --verify --strict`, leaf authority `Developer ID Application`, flags include `runtime` | Keeps it. The installed file is byte-identical to the release, so `ahma verify --self` finds its attestation. |
| Anything else, such as the linker's ad-hoc signature of a `cargo` build | Re-signs it ad hoc with the hardened runtime (`codesign --force --sign - --options runtime`), which prevents the `CODESIGNING` SIGKILL under memory pressure. This changes the file's SHA-256. |

Any Developer ID is kept: the decision is about runtime stability. Provenance has already
been established by the attestation. `ahma_update::install::keeps_existing_signature` and
`has_developer_id_runtime_signature` in `scripts/install.sh` implement the same check.

**Install receipt.** A re-signed file is no longer the file the attestation names, so a
lookup by its digest finds nothing. Without a record, that looks exactly like tampering. When
the installed bytes differ from the verified release bytes, the installer therefore writes
`ahma.install-receipt` beside the binary. It records:

- the artifact whose attestation passed, and its SHA-256: the release archive for
  `ahma update`, the release binary for `scripts/install.sh`;
- the SHA-256 of the binary as released;
- the SHA-256 of the binary as installed.

`ahma verify --self`, or `ahma verify <installed binary>`, on a file whose SHA-256 matches the
receipt's `installed_sha256` reports both facts and exits 0:

```text
Verified at install, then re-signed on this machine.
~/.local/bin/ahma (sha256:…) is not byte-identical to a released artifact,
so no attestation can name it. …
```

- **A receipt is a local record, not a signature.** Anything that can rewrite the binary can
  rewrite its receipt. For an independent check, verify the release archive
  [out of band](#out-of-band-verification).
- **A receipt for other bytes is ignored.** The binary is then verified strictly, as if there
  were no receipt.
- **Older installs have no receipt.** On macOS `ahma verify --self` then fails, with a note
  naming the likely cause. Run `ahma update --force` to reinstall with a receipt.
- **No receipt when verification was skipped.** `ahma update --insecure-skip-verify`, or the
  bootstrap installer run with `AHMA_INSECURE_SKIP_VERIFY=1`, leaves none, and removes an old
  one. To `ahma` itself that variable is retired and has no effect.
- **Uninstall removes it.** `ahma uninstall` deletes the receipt with the binary.

On Linux and Windows the installed binary is never re-signed, so it is always byte-identical
to the release and no receipt is written.

## Out-of-band verification

Any user or security team can verify a release artifact without installing ahma:

**Using the `gh` CLI (recommended):**
```bash
gh attestation verify ahma-release-linux-x86_64.tar.gz \
  --repo ahma-guild/ahma
```

**Programmatically** (for CI/CD pipelines):
```bash
# Download and check attestation metadata
gh api repos/ahma-guild/ahma/attestations/sha256:$(shasum -a 256 ahma | awk '{print $1}') \
  | jq '.attestations[0].bundle.verificationMaterial.certificate.rawBytes' | base64 -d | openssl x509 -noout -text
```

A release up to v0.24.0 was built when the repository was `ahma-labs/ahma`; its certificate
says so, and `gh` compares the name. Read the ids in that certificate (the second command)
or run `ahma verify` from v0.25.0 or later.

## The move from `ahma-labs` to `ahma-guild`

The organization was renamed in December 2026, after v0.24.0. An `ahma` up to v0.24.0
accepts only releases signed under the former name, so its `ahma update` refuses v0.25.0 and
later. Install once with the [install script](installation.md); from v0.25.0 on
`ahma update` works again.

## Why provenance has no keys to rotate

Key rotation is a non-concept for the Sigstore attestation. Each release gets a **new ephemeral
Fulcio certificate** that:
- Lives for ~10 minutes (the duration of one workflow run)
- Is bound to the exact workflow run's OIDC identity
- Is recorded in Rekor's transparency log

An attacker who compromises a developer machine gains nothing, because there is no
long-lived private key anywhere. An attacker who compromises GitHub Actions would need to
impersonate the exact OIDC identity of `ahma-guild/ahma` on `refs/heads/main` — which
GitHub's OIDC service refuses to issue outside of a legitimate workflow run.

This is about **provenance**. The [second signature](#a-second-signature-ml-dsa-87) is a
separate layer with one long-lived key; holding that key does not let someone pass the
provenance check. The macOS Developer-ID signature below is another separate layer that
Apple requires, and it does use long-lived credentials. They prove nothing about provenance
and `ahma` never checks them: holding them would let someone make a binary that macOS
accepts, but not one that `ahma update` or `ahma verify` accepts.

## macOS: Developer-ID signing and notarization

Status: **wired, inactive.** The release workflow signs and notarizes the macOS binary as
soon as the maintainer adds the secrets below. Until then, release binaries are signed ad hoc
by the linker, as before. SPEC R-SIGN.1 requires the Developer-ID signature, and SPEC §11
tracks it until the secrets are added.

**Why.** On Apple Silicon, ad-hoc signed code pages can fail re-validation when they fault
back in after eviction under memory pressure, and the kernel `SIGKILL`s the process (SPEC
R-SIGN). A Developer-ID signature with the hardened runtime and a secure timestamp is the
stable identity the OS expects. Notarization also lets a quarantined copy, such as a tarball
downloaded in a browser, run without the "cannot be verified" Gatekeeper block.

### What the workflow does

`job-release-binaries` in `.github/workflows/build.yml`, `darwin-arm64` leg only:

1. Builds the binary.
2. **If `APPLE_DEVELOPER_ID_P12` is set:**
   1. Imports the identity into a throwaway keychain.
   2. Runs `codesign --force --options runtime --timestamp` with the Developer ID.
   3. Checks the result with `codesign --verify --strict`, and confirms it has a
      `Developer ID Application` authority and the `runtime` flag.
   4. Zips the binary with `ditto` and submits it with `xcrun notarytool submit --wait`.
   5. Fails the leg, and prints the notarization log, unless Apple returns `Accepted`.
3. **If it is not set:** emits
   `::notice::Developer-ID signing skipped: APPLE_DEVELOPER_ID_P12 not set (SPEC R-SIGN.1)`
   and carries on.
4. Packages the binary, writes `SHA256SUMS`, uploads, and attests. Only then.
5. Deletes the keychain in an `always()` step.

**The order matters.** Signing rewrites the binary, which changes its SHA-256. The
attestations and `SHA256SUMS` are computed from whatever bytes exist when the "Package" step
runs, and `ahma update` / `ahma verify` find attestations **by digest**. Signing therefore
happens before packaging. That way the published archive, the published `SHA256SUMS` and the
attestation all describe the signed binary. Notarization does not change the file.

The workflow does not run `stapler staple`. A bare Mach-O executable has nowhere to hold a
ticket: only `.app`, `.pkg` and `.dmg` can be stapled. Gatekeeper looks the ticket up online,
using the binary's code-directory hash, the first time it launches a quarantined copy.

The secrets go only to the one step that signs, never to the job's environment. That keeps
the Developer ID private key away from `cargo build`, which runs the build scripts and
proc-macros of every third-party dependency.

### Turning on Developer-ID signing

You need an [Apple Developer Program](https://developer.apple.com/programs/) membership. Only
the **Account Holder** can create a Developer ID certificate.

Add these six **repository secrets** (*Settings → Secrets and variables → Actions*). Set all
six or none. If `APPLE_DEVELOPER_ID_P12` is set and any of the others is missing, the release
leg fails and names every missing secret. It never ships a signed but un-notarized binary.

| Secret | Value |
|---|---|
| `APPLE_DEVELOPER_ID_P12` | Base64 of a `.p12` export of the **Developer ID Application** certificate *with its private key* |
| `APPLE_DEVELOPER_ID_P12_PASSWORD` | The password you set when exporting the `.p12` |
| `APPLE_DEVELOPER_ID_NAME` | The full identity name, e.g. `Developer ID Application: Example Ltd (ABCDE12345)` |
| `APPLE_NOTARY_KEY_P8` | Base64 of the App Store Connect API key file `AuthKey_<KEY_ID>.p8` |
| `APPLE_NOTARY_KEY_ID` | That key's Key ID (10 characters) |
| `APPLE_NOTARY_ISSUER_ID` | The Issuer ID (a UUID) shown above the key list in App Store Connect |

**1. Create and export the Developer ID certificate.**

1. In Xcode, open *Settings → Accounts*, select the team, then *Manage Certificates… → + →
   Developer ID Application*. Or create it at
   [developer.apple.com → Certificates](https://developer.apple.com/account/resources/certificates/list)
   from a CSR made in Keychain Access.
2. In Keychain Access, open *login → My Certificates*. Expand the certificate to confirm it
   has its private key, right-click it, and choose *Export… → Personal Information Exchange
   (.p12)*. Set a strong password.
3. Store the secrets:

```bash
security find-identity -v -p codesigning     # copy the "Developer ID Application: …" name
base64 -i DeveloperID.p12 | gh secret set APPLE_DEVELOPER_ID_P12 --repo ahma-guild/ahma
gh secret set APPLE_DEVELOPER_ID_P12_PASSWORD --repo ahma-guild/ahma    # prompts
gh secret set APPLE_DEVELOPER_ID_NAME --repo ahma-guild/ahma \
  --body 'Developer ID Application: Example Ltd (ABCDE12345)'
rm DeveloperID.p12
```

**2. Create the notarization API key.**

1. In [App Store Connect → Users and Access → Integrations → App Store Connect
   API](https://appstoreconnect.apple.com/access/integrations/api), under *Team Keys*,
   generate a key with the **Developer** role.
2. Download `AuthKey_<KEY_ID>.p8`. Apple lets you download it **only once**.
3. Note the Key ID and the Issuer ID.
4. Check the key works, then store it:

```bash
xcrun notarytool history --key AuthKey_ABC123DEFG.p8 \
  --key-id ABC123DEFG --issuer 00000000-0000-0000-0000-000000000000
base64 -i AuthKey_ABC123DEFG.p8 | gh secret set APPLE_NOTARY_KEY_P8 --repo ahma-guild/ahma
gh secret set APPLE_NOTARY_KEY_ID --repo ahma-guild/ahma --body ABC123DEFG
gh secret set APPLE_NOTARY_ISSUER_ID --repo ahma-guild/ahma \
  --body 00000000-0000-0000-0000-000000000000
```

The next version bump that releases will sign and notarize. Look for
`Developer-ID signed and notarized …` in the `Release Binaries (darwin-arm64)` log, and check
a published binary:

```bash
tar -xzf ahma-release-darwin-arm64.tar.gz ahma
codesign --verify --strict --verbose=2 ahma
codesign --display --verbose=4 ahma 2>&1 | grep -E '^(Authority|Timestamp|CodeDirectory)'
# Authority=Developer ID Application: …   flags=0x10000(runtime)
```

**Rotation.** A Developer ID Application certificate is valid for five years. To replace the
certificate or the API key, overwrite the matching secrets; the workflow needs no change. To
turn signing off, delete `APPLE_DEVELOPER_ID_P12`.

### What changes for users

| | Before secrets are set (today) | After |
|---|---|---|
| macOS binary in the release archive | Linker ad-hoc signature | Developer ID, hardened runtime, secure timestamp, notarized |
| Browser-downloaded (quarantined) tarball | Gatekeeper blocks it; you need `xattr -d com.apple.quarantine` | Runs. Gatekeeper checks the ticket online on first launch |
| `ahma update`, `ahma verify`, `gh attestation verify`, `SHA256SUMS` | Work | Work unchanged. They are computed over the signed bytes |
| `scripts/install.sh`, `ahma update` | Re-sign the installed copy ad hoc with `--options runtime` (R-SIGN.1, local part) | Keep the Developer ID signature, so the installed file is byte-identical to the release and `ahma verify --self` finds its attestation; anything else is still re-signed ad hoc (see "macOS: signing at install") |
| Linux, Windows | — | No change |

## Offline / air-gapped use

Pass `--insecure-skip-verify` to bypass attestation verification:

```bash
ahma update --insecure-skip-verify
```

This skips the online Sigstore check and the second signature entirely. Use only in air-gapped environments or
when the GitHub API and Rekor are unreachable.

Bypassing verification is deliberately a **CLI flag only** — `AHMA_INSECURE_SKIP_VERIFY`
and `AHMA_INSECURE_SKIP_SIGNATURE` are retired and ignored with a loud warning, because a
security-tier setting must not be reachable from an environment a config file can set
(SPEC R-CFG2.3).

Alternatively, build from auditable source:
```bash
cargo install --git https://github.com/ahma-guild/ahma ahma_bin --bin ahma --root ~/.local --locked
```

## AGPL + Sigstore: two-layer supply chain defence

The `ahma` binary and security-relevant crates are **AGPL-3.0**. AGPL requires
source disclosure for any distributed or network-accessible modification, closing the route
of shipping a backdoored binary without publishing the changes. The Sigstore attestation
verifies that what you install was built from the published, auditable source by the
official CI pipeline — making an unsigned impostor immediately detectable.

## Known advisories in the verification stack

The Sigstore verification path depends transitively on `tough` (TUF). Accepted/tracked
third-party advisories affecting this stack — including their analysis and the condition
for closing them — are recorded in [security-advisories.md](security-advisories.md).
