//! Credential proofs made with the key of an X.509 certificate (feature
//! `x509`), such as a seal certificate of a public authority.
//!
//! The value of such a proof contains the certificate chain, the signature
//! algorithm and the signature. It holds when
//!
//! 1. the signature verifies with the key of the first certificate;
//! 2. that certificate has a path to one of the trust anchors of the
//!    [`PathValidator`], at the time of the check and under the
//!    [`ValidationPolicy`] of the caller, who also chooses there whether
//!    revocation is checked;
//! 3. the certificate names the issuer of the credential as a URI in its
//!    subject alternative names. Any other certificate below the same anchor
//!    could sign for every issuer otherwise.

use crate::credential_proof::{
    ProofError, check_period, malformed, refused, signed_bytes, unsigned_credential,
};
use crate::crypto_contexts::CERTIFICATE_CREDENTIAL_PROOF;
use crate::verifiable::{Proof, VerifiableCredential};
use chrono::{DateTime, Utc};
use legalis_crypto::encoding::{base64_decode, base64_encode, hex_encode};
use legalis_net::x509::{
    AlgorithmIdentifier, Certificate, GeneralName, PathValidator, RawSigner, ValidatedPath,
    ValidationPolicy,
};
use serde::{Deserialize, Serialize};

/// The type of the proofs made here.
pub const CERTIFICATE_PROOF_TYPE: &str = "LegalisX509Signature2026";

/// Most certificates a proof may contain.
const MAX_CERTIFICATES: usize = 10;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Value {
    /// DER, base64; the certificate of the signer first.
    certificates: Vec<String>,
    /// DER `AlgorithmIdentifier`, base64.
    algorithm: String,
    signature: String,
}

fn method_of(issuer: &str, certificate: &Certificate) -> String {
    format!(
        "{issuer}#x509-sha256-{}",
        hex_encode(&certificate.fingerprint_sha256())
    )
}

fn names(certificate: &Certificate, issuer: &str) -> bool {
    certificate
        .subject_alt_names()
        .iter()
        .any(|name| matches!(name, GeneralName::Uri(uri) if uri == issuer))
}

fn message(credential: &VerifiableCredential, proof: &Proof) -> Result<Vec<u8>, ProofError> {
    let mut message = CERTIFICATE_CREDENTIAL_PROOF.as_bytes().to_vec();
    message.push(0);
    message.extend(signed_bytes(unsigned_credential(credential)?, proof)?);
    Ok(message)
}

impl VerifiableCredential {
    /// Signs the credential with the key of the first certificate of
    /// `chain`. The others lead to a trust anchor, which itself can be left
    /// out.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when the chain is empty or its first
    /// certificate does not name the issuer; [`ProofError::Refused`] when
    /// the signer fails or its key is not that of the certificate.
    pub async fn sign_with_certificate(
        mut self,
        signer: &dyn RawSigner,
        chain: &[Certificate],
        created: DateTime<Utc>,
    ) -> Result<Self, ProofError> {
        let leaf = chain
            .first()
            .filter(|_| chain.len() <= MAX_CERTIFICATES)
            .ok_or_else(|| malformed(format!("a chain of {} certificates", chain.len())))?;
        if !names(leaf, &self.issuer) {
            return Err(malformed(format!(
                "the certificate does not name {}",
                self.issuer
            )));
        }
        let mut proof = Proof {
            proof_type: CERTIFICATE_PROOF_TYPE.to_string(),
            created,
            verification_method: method_of(&self.issuer, leaf),
            proof_purpose: "assertionMethod".to_string(),
            proof_value: String::new(),
        };
        let message = message(&self, &proof)?;
        let signature = signer.sign(&message).await.map_err(refused)?;
        let algorithm = signer.signature_algorithm();
        let algorithm = AlgorithmIdentifier::from_der(&algorithm.algorithm_identifier_der())
            .map_err(malformed)?;
        leaf.verify_signature(&algorithm, &message, &signature, &Default::default())
            .map_err(refused)?;
        let value = Value {
            certificates: chain.iter().map(|c| base64_encode(c.as_der())).collect(),
            algorithm: base64_encode(algorithm.as_der()),
            signature: base64_encode(&signature),
        };
        proof.proof_value = serde_json::to_string(&value).map_err(malformed)?;
        self.proof = Some(proof);
        Ok(self)
    }

    /// Checks a proof of [`Self::sign_with_certificate`] at the time `at`.
    /// CRLs are those given to the validator; nothing is fetched.
    ///
    /// The result says for each certificate of the path what is known about
    /// its revocation.
    ///
    /// # Errors
    ///
    /// The [`ProofError`] that names what does not hold.
    pub fn verify_with_certificates(
        &self,
        validator: &PathValidator,
        policy: &ValidationPolicy,
        at: DateTime<Utc>,
    ) -> Result<ValidatedPath, ProofError> {
        let proof = self.proof.as_ref().ok_or(ProofError::Missing)?;
        if proof.proof_type != CERTIFICATE_PROOF_TYPE {
            return Err(ProofError::UnsupportedType(proof.proof_type.clone()));
        }
        if proof.proof_purpose != "assertionMethod" {
            return Err(refused("it was not made for an assertion"));
        }
        if proof.created > at {
            return Err(ProofError::NotYetValid(proof.created));
        }
        let value: Value = serde_json::from_str(&proof.proof_value).map_err(malformed)?;
        if value.certificates.len() > MAX_CERTIFICATES {
            return Err(malformed("too many certificates"));
        }
        let chain = value
            .certificates
            .iter()
            .map(|der| {
                let der = base64_decode(der).map_err(malformed)?;
                Certificate::from_der(&der).map_err(malformed)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (leaf, others) = chain
            .split_first()
            .ok_or_else(|| malformed("no certificate"))?;
        if !names(leaf, &self.issuer) || proof.verification_method != method_of(&self.issuer, leaf)
        {
            return Err(ProofError::UntrustedMethod {
                controller: self.issuer.clone(),
                method: proof.verification_method.clone(),
            });
        }
        let algorithm =
            AlgorithmIdentifier::from_der(&base64_decode(&value.algorithm).map_err(malformed)?)
                .map_err(malformed)?;
        leaf.verify_signature(
            &algorithm,
            &message(self, proof)?,
            &base64_decode(&value.signature).map_err(malformed)?,
            policy.algorithms(),
        )
        .map_err(refused)?;
        let path = validator
            .validate_offline(leaf, others, at.into(), policy)
            .map_err(refused)?;
        check_period(self.issuance_date, self.expiration_date, at)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verifiable::CredentialSubject;
    use chrono::Duration;
    use legalis_net::test_util::x509::{CertificateSpec, KeyKind, TestCa, TestEndEntity};
    use legalis_net::x509::{Purpose, RevocationPolicy, RevocationStatus};

    const ISSUER: &str = "https://justice.example/";

    struct Setup {
        ca: TestCa,
        policy: ValidationPolicy,
        at: DateTime<Utc>,
    }

    impl Setup {
        fn new(revocation: RevocationPolicy) -> Self {
            let ca = TestCa::new(KeyKind::EcdsaP256).unwrap();
            // In the middle of the life of the certificates.
            let at = DateTime::<Utc>::from(ca.certificate().not_before()) + Duration::hours(2);
            Self {
                ca,
                policy: ValidationPolicy::builder(Purpose::document_signing())
                    .revocation(revocation)
                    .build()
                    .unwrap(),
                at,
            }
        }

        fn issue(&self, uri: &str) -> TestEndEntity {
            let not_before = self.ca.certificate().not_before();
            let spec = CertificateSpec::end_entity(
                "CN=Seal",
                KeyKind::Ed25519,
                &Purpose::document_signing(),
            )
            .validity(not_before, (self.at + Duration::days(20)).into())
            .uri(uri);
            self.ca.issue(&spec).unwrap()
        }

        async fn sign(&self, by: &TestEndEntity) -> Result<VerifiableCredential, ProofError> {
            let mut credential =
                VerifiableCredential::new(ISSUER, CredentialSubject::new("urn:statute:1"));
            credential.issuance_date = self.at;
            credential
                .sign_with_certificate(
                    &by.signer().unwrap(),
                    std::slice::from_ref(by.certificate()),
                    self.at,
                )
                .await
        }

        fn validator(&self) -> PathValidator {
            PathValidator::builder()
                .trust_anchor(self.ca.certificate().clone())
                .build()
                .unwrap()
        }
    }

    #[tokio::test]
    async fn a_certificate_of_the_issuer_is_accepted() {
        let setup = Setup::new(RevocationPolicy::None);
        let credential = setup.sign(&setup.issue(ISSUER)).await.unwrap();
        let credential = VerifiableCredential::from_json(&credential.to_json().unwrap()).unwrap();
        let path = credential
            .verify_with_certificates(&setup.validator(), &setup.policy, setup.at)
            .unwrap();
        assert!(matches!(path.revocation()[0], RevocationStatus::NotChecked));

        let mut changed = credential.clone();
        changed.credential_subject.add_claim("title", "x");
        assert!(matches!(
            changed.verify_with_certificates(&setup.validator(), &setup.policy, setup.at),
            Err(ProofError::Refused(_))
        ));
        let later = setup.at + Duration::days(21);
        assert!(
            credential
                .verify_with_certificates(&setup.validator(), &setup.policy, later)
                .is_err(),
            "the certificate has expired"
        );
        let stranger = Setup::new(RevocationPolicy::None);
        assert!(
            credential
                .verify_with_certificates(&stranger.validator(), &setup.policy, setup.at)
                .is_err(),
            "another trust anchor"
        );
    }

    #[tokio::test]
    async fn a_certificate_of_somebody_else_is_refused() {
        let setup = Setup::new(RevocationPolicy::None);
        let other = setup.issue("https://other.example/");
        assert!(matches!(
            setup.sign(&other).await,
            Err(ProofError::Malformed(_))
        ));
        // With the certificate exchanged in the finished proof.
        let mut credential = setup.sign(&setup.issue(ISSUER)).await.unwrap();
        let proof = credential.proof.as_mut().unwrap();
        let mut value: Value = serde_json::from_str(&proof.proof_value).unwrap();
        value.certificates = vec![base64_encode(other.certificate().as_der())];
        proof.proof_value = serde_json::to_string(&value).unwrap();
        assert!(matches!(
            credential.verify_with_certificates(&setup.validator(), &setup.policy, setup.at),
            Err(ProofError::UntrustedMethod { .. })
        ));
    }

    #[tokio::test]
    async fn required_revocation_information_must_be_there() {
        let setup = Setup::new(RevocationPolicy::Required);
        let credential = setup.sign(&setup.issue(ISSUER)).await.unwrap();
        assert!(matches!(
            credential.verify_with_certificates(&setup.validator(), &setup.policy, setup.at),
            Err(ProofError::Refused(_))
        ));
    }

    #[test]
    fn a_changed_proof_never_holds_or_panics() {
        use proptest::prelude::*;
        let setup = Setup::new(RevocationPolicy::None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let credential = runtime.block_on(setup.sign(&setup.issue(ISSUER))).unwrap();
        let value = credential.proof.as_ref().unwrap().proof_value.clone();
        let own: serde_json::Value = serde_json::from_str(&value).unwrap();
        let validator = setup.validator();
        proptest!(|(at in any::<prop::sample::Index>(), byte in 0x20u8..0x7f)| {
            let mut changed = value.clone().into_bytes();
            let at = at.index(changed.len());
            changed[at] = byte;
            let changed = String::from_utf8(changed).unwrap();
            let mut credential = credential.clone();
            credential.proof.as_mut().unwrap().proof_value = changed.clone();
            if credential.verify_with_certificates(&validator, &setup.policy, setup.at).is_ok() {
                let read: serde_json::Value = serde_json::from_str(&changed).unwrap();
                prop_assert_eq!(&read, &own);
            }
        });
    }
}
