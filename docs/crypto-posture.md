# Cryptography posture — what ahma uses, and what it is watching

**Status:** stable, on by default, introduced in v0.23.8; post-quantum release and bundle signing active from v0.24.0. SPEC: [R-CRYPTO](../SPEC.md), R-SIGN.6, R-CRED.12, R-DOCTOR.14.

## Why

In December 2026 the NSA advised moving to post-quantum cryptography at once, and listed
what to replace: TLS older than 1.3, key exchange with no post-quantum part, and
signatures on 256-bit curves (ECDSA P-256, Ed25519). No break of any of them is public.
The advice exists because traffic recorded today can be read later by whoever breaks its
key exchange, and because replacing keys takes years.

ahma is a security boundary, so it should not be the part of your setup that is still on
last year's defaults. This page says what ahma does about it, what it leaves to you with
one clear line, and what is still classical and why.

## What ahma does for you, with nothing to set up

| Where | What you get |
| --- | --- |
| Every HTTPS connection ahma makes (updates, model providers, MCP servers, fetched pages) | TLS 1.3 only. Key exchange is the hybrid `X25519MLKEM768` wherever the server has it: an attacker must break both X25519 and ML-KEM. |
| Release updates and verification (`ahma update`, `ahma verify`) | Dual-family verification from v0.24.0 on: Sigstore build provenance (classical) **and** a pinned ML-DSA-87 signature over a SHA-512 manifest of every release archive and raw binary ([release-signing.md](release-signing.md#a-second-signature-ml-dsa-87)). |
| MTDF tool bundles (`ahma bundle sign`, `ahma bundle verify`) | Optional post-quantum ML-DSA-87 signing over a canonical SHA-512 manifest, plus an optional load-time trust gate (`tools.trusted_bundle_keys`, [bundle-audit.md](bundle-audit.md)). |
| A server that offers only TLS 1.2 | Refused, with the host, the reason and the one setting that allows it ([`tls.allow_tls12`](settings.md#tls-12-hosts-tlsallow_tls12)). |
| ahma's own HTTP/3 listener (`ahma serve http`) | Hybrid key exchange or no connection; ECDSA P-384 certificates; no early data. A stored P-256 certificate is replaced when the server starts. |
| `git push` over SSH from the sandbox | The [SSH key broker](ssh-agent-broker.md) signs with ECDSA P-384 key files, and tells you once, at the question, where a P-256, short RSA or Ed25519 key stands. |
| The build | One crypto library (`aws-lc-rs`), no `ring`, no OpenSSL; a `rustls` new enough to prefer the hybrid whatever a dependency's features say. CI fails a change that goes back on any of these. |

## What is yours to decide

ahma brings these to you where you decide, in one line, and refuses nothing that would only
stop your work:

- **A host that needs TLS 1.2.** List it in `tls.allow_tls12`. ahma warns at the first
  TLS 1.2 connection in each process that it is not post-quantum hardened, and `ahma doctor`
  lists the hosts until you remove them.
- **Your SSH keys.** For a new key: `ssh-keygen -t ecdsa -b 384`. See
  [Key types](ssh-agent-broker.md#key-types).
- **Your SSH client's key-exchange order.** Some OpenSSH builds, macOS's among them, put a
  classical exchange first, and then use it even with a server that offers a post-quantum
  one. `ahma doctor` reports it with the two lines to add to `~/.ssh/config`.

## Checking a machine

```bash
ahma doctor              # includes the cryptography checks; silent on what is fine
ahma doctor --tls-probe  # also shakes hands with the endpoints ahma is configured to use
```

`--tls-probe` connects to where ahma looks for updates and to each model provider you
configured with an `https` URL, completes a TLS handshake, sends nothing, and reports the
TLS version and key-exchange group each one settled on. It takes no host of its own, so it
cannot be pointed anywhere you did not already configure. See
[doctor.md](doctor.md#cryptography).

## What is still classical

| What | Why | What would change it |
| --- | --- | --- |
| Key exchange with GitHub (`ahma update`, release downloads) | GitHub's servers offer no hybrid group; measured 2026-12-18 they accept only `X25519` and `secp256r1` from ahma's list. | GitHub turning one on. ahma already offers the hybrid first, so nothing changes on your side. |
| Sigstore provenance layer | Sigstore's keys are ECDSA P-256 and its digests SHA-256. | Mitigated from v0.24.0 by requiring **both** Sigstore provenance and ahma's pinned ML-DSA-87 signature over SHA-512 digests (`ahma update` and `ahma verify`, [release-signing.md](release-signing.md#a-second-signature-ml-dsa-87)). First-time bootstrap installs still rely on TOFU until Sigstore itself adopts post-quantum keys. |
| Certificates ahma makes | No certificate authority or client can use a post-quantum certificate today. P-384 is the classical strength the NSA keeps in the meantime, and a certificate signature cannot be attacked from a recording. | Post-quantum certificates in `rustls` and its clients. |
| Ed25519 SSH keys | Supported: no break is public, and it is what most people have. OpenSSH 10.6 has a post-quantum key type, `ssh-mldsa44-ed25519`, but GitHub does not accept it. | A public weakness, or GitHub accepting the post-quantum key type. |
| Cargo's and rustup's own downloads | Not ahma's code. On macOS and Windows no Cargo has post-quantum key exchange yet; rustup has it from 1.29.4. | A Cargo release for those two platforms; `ahma doctor` says when your Cargo or rustup is behind. |

Not affected, and left alone: session tokens and tab secrets (random bits, no public-key
mathematics), the browser pairing code (its strength is the miss limit), and SHA-256 file
digests.

## Watch list

These are the decisions on this page that a piece of news could change. At every release
the list is re-read, and each line is either confirmed or becomes a change (SPEC
R-CRYPTO.7). Last re-read: 2026-12-27.

| Watching | Change ahma when |
| --- | --- |
| Ed25519 | A weakness is published, or the NSA's advice becomes a deadline: stop advising nothing, and move the consent line from "first time" to "every time". |
| X25519 and P-256 in the client's key-exchange list | **TODO once GitHub enables hybrid PQ TLS:** `github.com`, `api.github.com`, `raw.githubusercontent.com`, `uploads.github.com`, `codeload.github.com`, and `ghcr.io` accept the hybrid or P-384: remove both 256-bit classical fallback groups from `tls_profile::key_exchange_groups` (SPEC R-CRYPTO.3, §11). |
| `X25519MLKEM768`, the 768-bit hybrid | `rustls` 0.23.49 cleared the 14-day dependency age gate on 25 December 2026. Not in 0.25.0, because it changes every handshake; next, in a change of its own: run `/ahmadev update` and add `SECP384R1MLKEM1024` ahead of `X25519MLKEM768` for clients and for ahma's listener. |
| Sigstore's keys and digests | Sigstore publishes a post-quantum plan: update the table above and [release-signing.md](release-signing.md). |
| The second release signature's key (`2027a`, required from `0.24.0`) | Pinned and required on `ahma update` and `ahma verify` (SPEC R-SIGN.6). At each release re-read: confirm the offline copy of the seed still matches the pin (`ahma release-manifest public-key`), and check whether rotation is due. |
| TLS 1.2 on the hosts ahma reaches by default | Any of them stops offering TLS 1.3 (CI's handshake tests would not catch a remote change; `ahma doctor --tls-probe` does). |
| Cargo on macOS and Windows | **TODO once upstream fixes ship** (cargo issues #17864 and #17857): change the doctor's toolchain finding from "nothing to do" to `rustup update stable`, as it was for rustup when 1.29.4 came out. |
| OpenSSH's post-quantum key type, `ssh-mldsa44-ed25519` (on by default since OpenSSH 10.6) | **TODO once GitHub accepts it:** teach the SSH key broker to parse and sign `ssh-mldsa44-ed25519` key files directly on the host and make `ssh-keygen -t mldsa44-ed25519` the key ahma advises (SPEC R-CRED.12, §11). Measured 2026-12-19, GitLab accepts it and GitHub and Bitbucket do not. |
| Post-quantum X.509 certificates and macOS Developer-ID secrets | **TODO:** (1) once `rustls` and clients support ML-DSA X.509 certificates, move `local_tls` from ECDSA P-384 to ML-DSA; (2) add the six Apple Developer-ID / notarization secrets (`docs/release-signing.md`, SPEC R-SIGN.1, §11) so macOS releases install byte-identical without ad-hoc local re-signing or `ahma.install-receipt`. |
| `aws-lc-rs` and `rustls` advisories | Any RustSec advisory: `cargo deny check` runs on every PR. |

## See also

- [settings.md](settings.md#tls-12-hosts-tlsallow_tls12): `tls.allow_tls12`
- [ssh-agent-broker.md](ssh-agent-broker.md#key-types): SSH key types
- [connection-modes.md](connection-modes.md): the HTTP/3 listener
- [doctor.md](doctor.md#cryptography): the cryptography checks
- [release-signing.md](release-signing.md): how a release is verified
- SPEC: R-CRYPTO.1 to R-CRYPTO.7 (the rules, the inventory of every algorithm, and this
  watch list), R-CRED.12, R-DOCTOR.14
