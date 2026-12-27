//! The certificate identity policy `ahma verify` / `ahma update` enforce.
//!
//! A Sigstore signature only says "some Fulcio-certified identity signed this".
//! The policy is what turns that into "ahma's own GitHub Actions pipeline signed
//! this", so it is the part that must not be loose (SPEC R-SIGN.7).
//!
//! Four bindings are required, all of them exact:
//!
//! 1. **OIDC issuer** (Fulcio OID `1.3.6.1.4.1.57264.1.1`) is GitHub Actions'
//!    token issuer. Without this, any Sigstore identity from any issuer that
//!    happened to mention our repository would pass.
//! 2. **Repository id** (OID `…57264.1.15`) is [`REPOSITORY_ID`].
//! 3. **Repository owner id** (OID `…57264.1.17`) is [`REPOSITORY_OWNER_ID`].
//! 4. **Name**: the workflow repository (OID `…57264.1.5`) is one of
//!    [`REPOSITORY_NAMES`], and the Subject Alternative Name (the
//!    `build_signer_uri`) starts with `https://github.com/` and that same name and
//!    `/`, so the signing workflow lives in our repository rather than merely being
//!    run by it.
//!
//! A name on GitHub can change hands: rename an organization and anyone may
//! register the old name. The ids are GitHub's own, are never reused and survive a
//! rename. They are what lets a release made under a former name still verify
//! while a stranger who takes that name cannot sign for ahma.
//!
//! The workflow *file* and *ref* are deliberately not pinned: that would reject
//! already-published releases built by a differently-named workflow.

use sigstore::bundle::verify::policy::{
    GitHubWorkflowRepository, OIDCIssuer, PolicyError, VerificationPolicy,
};
use x509_cert::Certificate;
use x509_cert::der::{Decode as _, asn1::Utf8StringRef, oid::ObjectIdentifier};
use x509_cert::ext::pkix::{SubjectAltName, name::GeneralName};

/// The OIDC issuer every GitHub Actions Fulcio certificate carries.
pub(crate) const GITHUB_ACTIONS_OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";

/// GitHub's id of ahma's repository (`gh api repos/ahma-guild/ahma --jq .id`).
const REPOSITORY_ID: &str = "1357515553";

/// GitHub's id of the organization that owns it (`… --jq .owner.id`).
const REPOSITORY_OWNER_ID: &str = "325028426";

/// What the repository is called, and what it was called when it published a
/// release that can still be verified (0.24.0 and before, until December 2026).
const REPOSITORY_NAMES: [&str; 2] = ["ahma-guild/ahma", "ahma-labs/ahma"];

const REPOSITORY_ID_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.15");
const REPOSITORY_OWNER_ID_OID: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.17");

/// Requires a Fulcio extension that holds a DER `UTF8String` to equal `expected`.
struct ExtensionIs {
    name: &'static str,
    oid: ObjectIdentifier,
    expected: &'static str,
}

impl VerificationPolicy for ExtensionIs {
    fn verify(&self, cert: &Certificate) -> Result<(), PolicyError> {
        let extension = cert
            .tbs_certificate()
            .extensions()
            .and_then(|all| all.iter().find(|e| e.extn_id == self.oid))
            .ok_or(PolicyError::ExtensionNotFound)?;
        let actual = Utf8StringRef::from_der(extension.extn_value.as_bytes())
            .map_or("(not a UTF8String)", |s| s.as_str());
        if actual == self.expected {
            return Ok(());
        }
        Err(PolicyError::ExtensionCheckFailed {
            extension: self.name.to_owned(),
            expected: self.expected.to_owned(),
            actual: actual.to_owned(),
        })
    }
}

/// Requires at least one SAN URI under `https://github.com/{name}/`.
///
/// `sigstore`'s own [`sigstore::bundle::verify::policy::Identity`] matches a SAN
/// *exactly*, which would mean pinning the workflow file and git ref. This is the
/// prefix form: it binds the signer URI to our repository while leaving the
/// workflow file and ref unpinned.
struct SignerUriUnderRepository {
    prefix: String,
}

impl SignerUriUnderRepository {
    fn new(name: &str) -> Self {
        Self {
            // Trailing slash matters: without it `ahma-guild/ahma-evil` would
            // also match.
            prefix: format!("https://github.com/{name}/"),
        }
    }
}

impl VerificationPolicy for SignerUriUnderRepository {
    fn verify(&self, cert: &Certificate) -> Result<(), PolicyError> {
        let (_, san): (bool, SubjectAltName) = match cert.tbs_certificate().get_extension() {
            Ok(Some(result)) => result,
            _ => return Err(PolicyError::ExtensionNotFound),
        };

        let uris: Vec<&str> = san
            .0
            .iter()
            .filter_map(|name| match name {
                GeneralName::UniformResourceIdentifier(uri) => Some(uri.as_str()),
                _ => None,
            })
            .collect();

        if uris.iter().any(|uri| uri.starts_with(&self.prefix)) {
            return Ok(());
        }
        Err(PolicyError::ExtensionCheckFailed {
            extension: "SubjectAltName".to_owned(),
            expected: format!("{}*", self.prefix),
            actual: uris.join(", "),
        })
    }
}

/// The bindings every ahma release certificate must satisfy.
pub(crate) struct AhmaReleaseIdentity;

impl VerificationPolicy for AhmaReleaseIdentity {
    fn verify(&self, cert: &Certificate) -> Result<(), PolicyError> {
        OIDCIssuer(GITHUB_ACTIONS_OIDC_ISSUER.to_owned()).verify(cert)?;
        ExtensionIs {
            name: "repository id",
            oid: REPOSITORY_ID_OID,
            expected: REPOSITORY_ID,
        }
        .verify(cert)?;
        ExtensionIs {
            name: "repository owner id",
            oid: REPOSITORY_OWNER_ID_OID,
            expected: REPOSITORY_OWNER_ID,
        }
        .verify(cert)?;

        // The repository and the signer URI have to agree on one name.
        let under = |name: &str| {
            GitHubWorkflowRepository(name.to_owned()).verify(cert)?;
            SignerUriUnderRepository::new(name).verify(cert)
        };
        let [current, former @ ..] = REPOSITORY_NAMES;
        // Reported against the current name, which is the one a reader knows.
        under(current).or_else(|e| {
            former
                .iter()
                .any(|name| under(name).is_ok())
                .then_some(())
                .ok_or(e)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

    /// The leaf certificate of the real ahma 0.24.0 Linux archive, signed on
    /// 19 December 2026, when the repository was `ahma-labs/ahma`.
    const RELEASE_0_24_0: &str = include_str!("../../tests/fixtures/ahma_0.24.0_leaf.b64");

    /// The bundle of the real ahma 0.19.7, built in `paulirotta/ahma`, which is
    /// another repository with another id.
    const RELEASE_0_19_7: &str =
        include_str!("../../tests/fixtures/ahma_build_provenance_bundle.json");

    fn from_base64(text: &str) -> Certificate {
        let der = BASE64
            .decode(text.trim())
            .expect("certificate must be base64");
        Certificate::from_der(&der).expect("certificate must be valid DER")
    }

    /// A certificate with the identity fields Fulcio writes. The policy is not
    /// what checks the signature chain, so a self-signed one will do.
    struct Identity {
        issuer: &'static str,
        repository: &'static str,
        signer: &'static str,
        repository_id: &'static str,
        owner_id: &'static str,
    }

    const OURS: Identity = Identity {
        issuer: GITHUB_ACTIONS_OIDC_ISSUER,
        repository: "ahma-guild/ahma",
        signer: "ahma-guild/ahma",
        repository_id: REPOSITORY_ID,
        owner_id: REPOSITORY_OWNER_ID,
    };

    impl Identity {
        fn check(&self) -> Result<(), PolicyError> {
            let fulcio = |n: u64, content: Vec<u8>| {
                rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 57264, 1, n], content)
            };
            let utf8 = |s: &str| {
                let mut der = vec![0x0c, u8::try_from(s.len()).unwrap()];
                der.extend(s.as_bytes());
                der
            };
            let mut params = rcgen::CertificateParams::default();
            let san = format!(
                "https://github.com/{}/.github/workflows/build.yml@refs/heads/main",
                self.signer
            );
            params.subject_alt_names = vec![rcgen::SanType::URI(san.try_into().unwrap())];
            params.custom_extensions = vec![
                fulcio(1, self.issuer.into()),
                fulcio(5, self.repository.into()),
                fulcio(15, utf8(self.repository_id)),
                fulcio(17, utf8(self.owner_id)),
            ];
            let key = rcgen::KeyPair::generate().unwrap();
            let der = params.self_signed(&key).unwrap().der().to_vec();
            AhmaReleaseIdentity.verify(&Certificate::from_der(&der).unwrap())
        }
    }

    #[test]
    fn a_release_built_under_the_current_name_is_accepted() {
        OURS.check().expect("the repository's own release");
    }

    #[test]
    fn the_real_0_24_0_release_built_under_the_former_name_is_accepted() {
        AhmaReleaseIdentity
            .verify(&from_base64(RELEASE_0_24_0))
            .expect("a release published before the rename");
    }

    /// Whoever registers a name ahma no longer uses, or recreates the repository
    /// under one it does, gets other ids.
    #[test]
    fn a_stranger_who_takes_one_of_our_names_is_rejected() {
        for name in REPOSITORY_NAMES {
            for (repository_id, owner_id, reason) in [
                ("1999999999", "399999999", "repository id"),
                ("1999999999", REPOSITORY_OWNER_ID, "repository id"),
                (REPOSITORY_ID, "399999999", "repository owner id"),
            ] {
                let err = Identity {
                    repository: name,
                    signer: name,
                    repository_id,
                    owner_id,
                    ..OURS
                }
                .check()
                .expect_err("another repository's certificate");
                assert!(err.to_string().contains(reason), "{name}: {err}");
            }
        }
    }

    #[test]
    fn a_name_that_is_not_ours_is_rejected() {
        for name in [
            "attacker/ahma",
            "ahma-guild/ahma-evil",
            "ahma-guild/not-ahma",
        ] {
            for (repository, signer) in [(name, name), (name, OURS.signer), (OURS.repository, name)]
            {
                Identity {
                    repository,
                    signer,
                    ..OURS
                }
                .check()
                .expect_err("a certificate that names another repository");
            }
        }
    }

    #[test]
    fn a_repository_and_a_signer_under_two_of_our_names_are_rejected() {
        Identity {
            signer: "ahma-labs/ahma",
            ..OURS
        }
        .check()
        .expect_err("GitHub writes both under the name the repository has");
    }

    #[test]
    fn another_oidc_issuer_is_rejected() {
        Identity {
            issuer: "https://accounts.google.com",
            ..OURS
        }
        .check()
        .expect_err("a certificate from another issuer");
    }

    #[test]
    fn a_certificate_without_the_ids_is_rejected() {
        let mut params = rcgen::CertificateParams::default();
        params.custom_extensions = vec![rcgen::CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 4, 1, 57264, 1, 1],
            GITHUB_ACTIONS_OIDC_ISSUER.into(),
        )];
        let key = rcgen::KeyPair::generate().unwrap();
        let der = params.self_signed(&key).unwrap().der().to_vec();
        let err = AhmaReleaseIdentity
            .verify(&Certificate::from_der(&der).unwrap())
            .expect_err("no repository id");
        assert!(matches!(err, PolicyError::ExtensionNotFound), "{err}");
    }

    #[test]
    fn a_real_certificate_of_another_repository_is_rejected() {
        let bundle: serde_json::Value = serde_json::from_str(RELEASE_0_19_7).unwrap();
        let leaf = bundle["verificationMaterial"]["certificate"]["rawBytes"]
            .as_str()
            .expect("fixture must carry a leaf certificate");
        AhmaReleaseIdentity
            .verify(&from_base64(leaf))
            .expect_err("built in paulirotta/ahma");
    }
}
