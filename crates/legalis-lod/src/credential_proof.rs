//! Proofs of verifiable credentials and presentations.
//!
//! A proof is a signature of legalis-crypto (Ed25519, ML-DSA or a hybrid of
//! both) over the RFC 8785 canonical JSON of the document and of all of the
//! proof but its value. Its type is [`PROOF_TYPE`]. It is a format of this
//! crate; proofs of the W3C cryptosuite `eddsa-rdfc-2022`, which other
//! systems can read, are made and checked in [`crate::data_integrity`].
//!
//! A presentation can be signed as the answer to a [`PresentationRequest`],
//! so that it cannot be shown again or to somebody else.
//!
//! Whether a proof holds depends on which keys may speak for an issuer. That
//! is for the caller to say, in a [`CredentialTrust`]; nothing in a document
//! is taken as evidence of it.
//!
//! ```
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, Validity};
//! use legalis_lod::credential_proof::CredentialTrust;
//! use legalis_lod::verifiable::{CredentialSubject, VerifiableCredential};
//!
//! let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
//! let method = "did:web:justice.example#key-1";
//! let mut trust = CredentialTrust::new();
//! trust.authorize("did:web:justice.example", method, key.public_key(), Validity::unbounded())?;
//!
//! let mut subject = CredentialSubject::new("https://justice.example/statute/1");
//! subject.add_claim("title", "Data Act");
//! let credential = VerifiableCredential::new("did:web:justice.example", subject);
//! let now = chrono::Utc::now();
//! let credential = credential.sign_with(&key, method, now)?;
//! let verified = credential.verify_with(&trust, now)?;
//! assert_eq!(verified.controller, "did:web:justice.example");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::LodError;
use crate::crypto_contexts;
use crate::did::{Did, DidKey};
use crate::did_document::ResolvedDid;
use crate::verifiable::{Proof, VerifiableCredential, VerifiablePresentation};
use chrono::{DateTime, Utc};
use legalis_crypto::commit::{Disclosure, RecordBuilder, SignedRecord};
use legalis_crypto::multiformats::{Multibase, multibase_decode};
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, Signer, TrustStore, Validity};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::SystemTime;

/// The type of the proofs made here.
pub const PROOF_TYPE: &str = "LegalisCanonicalJsonSignature2026";

/// The type of the proofs of a presentation that answer a
/// [`PresentationRequest`].
pub const ANSWER_PROOF_TYPE: &str = "LegalisCanonicalJsonAnswer2026";

/// Purpose of a proof of an issuer.
const ASSERTION: &str = "assertionMethod";
/// Purpose of a proof of a holder.
const AUTHENTICATION: &str = "authentication";

/// Why a proof was not made or does not hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProofError {
    /// The document has no proof.
    #[error("the document has no proof")]
    Missing,
    /// The proof is of a kind that is not implemented.
    #[error("proof type {0:?} is not supported")]
    UnsupportedType(String),
    /// No trusted key is known under this name for this controller.
    #[error("{method} is not a trusted verification method of {controller}")]
    UntrustedMethod {
        /// Who should have signed.
        controller: String,
        /// The verification method the proof names.
        method: String,
    },
    /// The document or its proof is dated after the time of the check.
    #[error("not valid before {0}")]
    NotYetValid(DateTime<Utc>),
    /// The document has expired.
    #[error("expired at {0}")]
    Expired(DateTime<Utc>),
    /// The document cannot be signed or checked as it is.
    #[error("malformed: {0}")]
    Malformed(String),
    /// The signature does not hold, or its key is not usable at that time.
    #[error("proof refused: {0}")]
    Refused(String),
    /// The issuer can withdraw the credential, and nobody has looked whether
    /// it did.
    #[error("the credentialStatus of the credential was not checked")]
    StatusNotChecked,
}

impl From<ProofError> for LodError {
    fn from(error: ProofError) -> Self {
        match error {
            ProofError::UnsupportedType(_) => Self::unsupported(error),
            other => Self::SerializationError(other.to_string()),
        }
    }
}

pub(crate) fn malformed(error: impl std::fmt::Display) -> ProofError {
    ProofError::Malformed(error.to_string())
}

pub(crate) fn refused(error: impl std::fmt::Display) -> ProofError {
    ProofError::Refused(error.to_string())
}

struct Method {
    controller: String,
    key: PublicKeyId,
    store: TrustStore,
    /// What the key may sign for; `None` for everything.
    purposes: Option<Vec<String>>,
}

impl Method {
    fn may_sign_for(&self, purpose: &str) -> bool {
        self.purposes
            .as_ref()
            .is_none_or(|purposes| purposes.iter().any(|known| known == purpose))
    }
}

/// The keys that may sign for issuers and holders.
#[derive(Default)]
pub struct CredentialTrust {
    methods: BTreeMap<String, Method>,
}

impl std::fmt::Debug for CredentialTrust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.methods.keys()).finish()
    }
}

impl CredentialTrust {
    /// Trusts nobody.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets `key` sign for `controller` under the name `method`, which is the
    /// identifier of the controller with a fragment, such as
    /// `did:web:justice.example#key-1`.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when the method does not belong to the
    /// controller or is known already.
    pub fn authorize(
        &mut self,
        controller: &str,
        method: &str,
        key: &PublicKey,
        validity: Validity,
    ) -> Result<(), ProofError> {
        self.insert(controller, method, key, validity, None)
    }

    /// Lets the Ed25519 keys of a DID document sign for the DID, each for
    /// the purposes that the document lists it under and until the document
    /// says that it expires or was revoked. Returns the names of their
    /// verification methods.
    ///
    /// Whether the document really is that of the DID is not checked here:
    /// get it from a resolver (`did_web::DidWebResolver`, feature `did-web`)
    /// or from a source you trust. Keys that another controller holds and
    /// keys of other algorithms are passed over.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when a method is known already; nothing is
    /// added then.
    pub fn authorize_document(
        &mut self,
        document: &ResolvedDid,
    ) -> Result<Vec<String>, ProofError> {
        let controller = document.did().to_uri();
        let usable: Vec<_> = document
            .methods()
            .iter()
            .filter(|method| method.controller == controller)
            .filter(|method| method.id.starts_with(&format!("{controller}#")))
            .filter_map(|method| Some((method, method.key.as_ref()?)))
            .collect();
        if let Some((known, _)) = usable
            .iter()
            .find(|(method, _)| self.methods.contains_key(&method.id))
        {
            return Err(malformed(format!("{} has a key already", known.id)));
        }
        for (method, key) in &usable {
            let validity = match method.expires {
                Some(end) => Validity::unbounded().until(end.into()),
                None => Validity::unbounded(),
            };
            let purposes = Some(method.relationships.iter().cloned().collect());
            self.insert(&controller, &method.id, key, validity, purposes)?;
            if let Some(at) = method.revoked {
                self.revoke(&method.id, at)?;
            }
        }
        Ok(usable
            .into_iter()
            .map(|(method, _)| method.id.clone())
            .collect())
    }

    fn insert(
        &mut self,
        controller: &str,
        method: &str,
        key: &PublicKey,
        validity: Validity,
        purposes: Option<Vec<String>>,
    ) -> Result<(), ProofError> {
        let fragment = method
            .strip_prefix(controller)
            .and_then(|rest| rest.strip_prefix('#'));
        if controller.is_empty() || fragment.is_none_or(str::is_empty) {
            return Err(malformed(format!(
                "{method:?} is no verification method of {controller:?}"
            )));
        }
        if self.methods.contains_key(method) {
            return Err(malformed(format!("{method} has a key already")));
        }
        let mut store = TrustStore::new();
        let key = store.insert(key.clone(), validity).map_err(malformed)?;
        let controller = controller.to_string();
        self.methods.insert(
            method.to_string(),
            Method {
                controller,
                key,
                store,
                purposes,
            },
        );
        Ok(())
    }

    /// Trusts a `did:key`, which contains its key, and returns the name of
    /// its verification method.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when the identifier is no `did:key` of an
    /// Ed25519 key.
    pub fn authorize_did_key(&mut self, did: &Did) -> Result<String, ProofError> {
        let key = DidKey::public_key(did).map_err(malformed)?;
        let method = DidKey::verification_method(did).map_err(malformed)?;
        self.authorize(&did.to_uri(), &method, &key, Validity::unbounded())?;
        Ok(method)
    }

    /// Stops trusting a key from a point in time on.
    ///
    /// # Errors
    ///
    /// [`ProofError::UntrustedMethod`] when it is not known.
    pub fn revoke(&mut self, method: &str, at: DateTime<Utc>) -> Result<(), ProofError> {
        let entry = self
            .methods
            .get_mut(method)
            .ok_or_else(|| ProofError::UntrustedMethod {
                controller: String::new(),
                method: method.to_string(),
            })?;
        entry.store.revoke(&entry.key, at.into()).map_err(malformed)
    }

    fn method(&self, controller: &str, method: &str, purpose: &str) -> Result<&Method, ProofError> {
        self.methods
            .get(method)
            .filter(|entry| entry.controller == controller && entry.may_sign_for(purpose))
            .ok_or_else(|| ProofError::UntrustedMethod {
                controller: controller.to_string(),
                method: method.to_string(),
            })
    }

    /// The key of a method, when it may sign for this purpose and is valid
    /// and not revoked at the time `at`. For signatures that are not those
    /// of legalis-crypto and therefore not checked by the store.
    pub(crate) fn usable_key(
        &self,
        controller: &str,
        method: &str,
        purpose: &str,
        at: DateTime<Utc>,
    ) -> Result<(PublicKeyId, &PublicKey), ProofError> {
        let entry = self.method(controller, method, purpose)?;
        let time = SystemTime::from(at);
        let key = entry
            .store
            .get(&entry.key)
            .filter(|key| {
                key.validity().contains(time) && key.revoked_at().is_none_or(|end| time < end)
            })
            .ok_or_else(|| refused(format!("the key {method} is not usable at {at}")))?;
        Ok((entry.key, key.public_key()))
    }
}

/// What a proof that holds has shown.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedProof {
    /// The issuer or holder that signed.
    pub controller: String,
    /// The verification method that was used.
    pub method: String,
    /// The key that signed.
    pub key: PublicKeyId,
}

/// The bytes that are signed: the document without a proof, and the proof
/// without its value.
pub(crate) fn signed_bytes(document: Value, proof: &Proof) -> Result<Vec<u8>, ProofError> {
    let proof = json!({
        "type": proof.proof_type,
        "created": proof.created,
        "verificationMethod": proof.verification_method,
        "proofPurpose": proof.proof_purpose,
    });
    legalis_crypto::canonical::to_canonical_bytes(&json!({ "document": document, "proof": proof }))
        .map_err(malformed)
}

/// The JSON of a credential without its proof.
pub(crate) fn unsigned_credential(credential: &VerifiableCredential) -> Result<Value, ProofError> {
    // The claims are written next to the identifier, so a claim of that name
    // would take its place.
    if credential.credential_subject.claims.contains_key("id") {
        return Err(malformed("a claim is named \"id\""));
    }
    without_proof(serde_json::to_value(credential))
}

fn without_proof(document: serde_json::Result<Value>) -> Result<Value, ProofError> {
    let mut document = document.map_err(malformed)?;
    if let Some(members) = document.as_object_mut() {
        members.remove("proof");
    }
    Ok(document)
}

fn unsigned_presentation(presentation: &VerifiablePresentation) -> Result<Value, ProofError> {
    for credential in &presentation.verifiable_credential {
        unsigned_credential(credential)?;
    }
    without_proof(serde_json::to_value(presentation))
}

/// What a verifier asks a holder to sign, so that a presentation is neither
/// shown a second time nor passed on to another verifier.
///
/// Make one for every presentation you ask for, keep it, and use it once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationRequest {
    challenge: String,
    domain: String,
}

impl PresentationRequest {
    /// A request of the verifier `domain` with a random challenge of 256
    /// bits.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] for an empty domain, and
    /// [`ProofError::Refused`] when the system gives no random numbers.
    pub fn new(domain: &str) -> Result<Self, ProofError> {
        let random: [u8; 32] = legalis_crypto::rand::random_array().map_err(refused)?;
        Self::with_challenge(&Multibase::Base64Url.encode(&random), domain)
    }

    /// A request with this challenge: one that was received from a verifier
    /// or stored by it.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when one of them is empty.
    pub fn with_challenge(challenge: &str, domain: &str) -> Result<Self, ProofError> {
        if challenge.is_empty() || domain.is_empty() {
            return Err(malformed("a request without a challenge or a domain"));
        }
        Ok(Self {
            challenge: challenge.to_string(),
            domain: domain.to_string(),
        })
    }

    /// The challenge.
    #[must_use]
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// Who asks.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The presentation together with this request.
    fn bind(&self, presentation: Value) -> Value {
        json!({
            "presentation": presentation,
            "challenge": self.challenge,
            "domain": self.domain,
        })
    }
}

/// One use of a proof: its type, signing context and purpose.
#[derive(Clone, Copy)]
struct Use {
    proof_type: &'static str,
    context: &'static str,
    purpose: &'static str,
}

const ISSUED: Use = Use {
    proof_type: PROOF_TYPE,
    context: crypto_contexts::CREDENTIAL_PROOF,
    purpose: ASSERTION,
};
const PRESENTED: Use = Use {
    proof_type: PROOF_TYPE,
    context: crypto_contexts::PRESENTATION_PROOF,
    purpose: AUTHENTICATION,
};
const ANSWERED: Use = Use {
    proof_type: ANSWER_PROOF_TYPE,
    context: crypto_contexts::PRESENTATION_ANSWER,
    purpose: AUTHENTICATION,
};

fn make(
    document: Value,
    usage: Use,
    signer: &dyn Signer,
    method: &str,
    created: DateTime<Utc>,
) -> Result<Proof, ProofError> {
    let mut proof = Proof {
        proof_type: usage.proof_type.to_string(),
        created,
        verification_method: method.to_string(),
        proof_purpose: usage.purpose.to_string(),
        proof_value: String::new(),
    };
    let bytes = signed_bytes(document, &proof)?;
    let signature = signer.sign(usage.context, &bytes).map_err(refused)?;
    proof.proof_value = Multibase::Base64Url.encode(&signature.to_bytes());
    Ok(proof)
}

fn check(
    document: Value,
    proof: Option<&Proof>,
    usage: Use,
    controller: &str,
    trust: &CredentialTrust,
    at: DateTime<Utc>,
) -> Result<VerifiedProof, ProofError> {
    let proof = proof.ok_or(ProofError::Missing)?;
    if proof.proof_type != usage.proof_type {
        return Err(ProofError::UnsupportedType(proof.proof_type.clone()));
    }
    if proof.proof_purpose != usage.purpose {
        return Err(refused(format!(
            "it was made for {:?}, not for {:?}",
            proof.proof_purpose, usage.purpose
        )));
    }
    if proof.created > at {
        return Err(ProofError::NotYetValid(proof.created));
    }
    let method = trust.method(controller, &proof.verification_method, usage.purpose)?;
    // One signature has one spelling: another base would be a changed text
    // that verifies.
    let (base, signature) = multibase_decode(&proof.proof_value).map_err(malformed)?;
    if base != Multibase::Base64Url {
        return Err(malformed("the proof value is no base64url text"));
    }
    let signature = Signature::from_bytes(&signature).map_err(malformed)?;
    let key = method
        .store
        .verify_at(
            at.into(),
            usage.context,
            &signed_bytes(document, proof)?,
            &signature,
        )
        .map_err(refused)?;
    Ok(VerifiedProof {
        controller: controller.to_string(),
        method: proof.verification_method.clone(),
        key,
    })
}

pub(crate) fn check_period(
    issued: DateTime<Utc>,
    expires: Option<DateTime<Utc>>,
    at: DateTime<Utc>,
) -> Result<(), ProofError> {
    if issued > at {
        return Err(ProofError::NotYetValid(issued));
    }
    match expires {
        Some(expires) if expires <= at => Err(ProofError::Expired(expires)),
        _ => Ok(()),
    }
}

impl VerifiableCredential {
    /// Reads a credential and refuses JSON that says anything this type does
    /// not hold: unknown members would not be covered by a proof.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] also for repeated members.
    pub fn from_json_strict(json: &str) -> Result<Self, ProofError> {
        let value = legalis_crypto::canonical::parse_strict(json).map_err(malformed)?;
        let credential: Self = serde_json::from_value(value.clone()).map_err(malformed)?;
        if serde_json::to_value(&credential).map_err(malformed)? != value {
            return Err(malformed(
                "the credential has members or forms that are not supported",
            ));
        }
        Ok(credential)
    }

    /// Signs the credential for its issuer. A proof it has is replaced.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when a claim is named `id`,
    /// [`ProofError::Refused`] when the signer fails.
    pub fn sign_with(
        mut self,
        signer: &dyn Signer,
        method: &str,
        created: DateTime<Utc>,
    ) -> Result<Self, ProofError> {
        let document = unsigned_credential(&self)?;
        self.proof = Some(make(document, ISSUED, signer, method, created)?);
        Ok(self)
    }

    /// Checks that a trusted key of the issuer signed this credential, and
    /// that it is valid at the time `at`.
    ///
    /// Whether the issuer has withdrawn the credential since is not checked:
    /// this type has no `credentialStatus`. What is checked are the fields of
    /// this type; [`Self::from_json`] drops members it does not know, so use
    /// [`Self::from_json_strict`] for text that is handed on afterwards.
    ///
    /// # Errors
    ///
    /// The [`ProofError`] that names what does not hold.
    pub fn verify_with(
        &self,
        trust: &CredentialTrust,
        at: DateTime<Utc>,
    ) -> Result<VerifiedProof, ProofError> {
        let document = unsigned_credential(self)?;
        let verified = check(
            document,
            self.proof.as_ref(),
            ISSUED,
            &self.issuer,
            trust,
            at,
        )?;
        check_period(self.issuance_date, self.expiration_date, at)?;
        Ok(verified)
    }

    /// Signs the credential so that its holder can disclose single claims:
    /// each field is committed to under its own salt. The result contains
    /// the salts and belongs to the holder; [`disclose`] makes what is
    /// shown to others.
    ///
    /// # Errors
    ///
    /// As [`Self::sign_with`].
    pub fn sign_disclosable(&self, signer: &dyn Signer) -> Result<SignedRecord, ProofError> {
        unsigned_credential(self)?;
        let mut claims: Vec<_> = self.credential_subject.claims.iter().collect();
        claims.sort();
        let head = [
            ("issuer", json!(self.issuer)),
            ("issuanceDate", json!(self.issuance_date)),
            ("expirationDate", json!(self.expiration_date)),
            ("id", json!(self.id)),
            ("type", json!(self.credential_type)),
            ("subject", json!(self.credential_subject.id)),
        ];
        let mut record =
            RecordBuilder::new(crypto_contexts::DISCLOSABLE_CREDENTIAL).map_err(malformed)?;
        for (name, value) in &head {
            record = record.json_field(name, value).map_err(malformed)?;
        }
        for (name, value) in claims {
            record = record
                .json_field(&format!("{CLAIM}{name}"), &json!(value))
                .map_err(malformed)?;
        }
        record
            .build()
            .map_err(malformed)?
            .sign(signer)
            .map_err(refused)
    }
}

/// Before the name of a claim in a disclosable credential.
const CLAIM: &str = "claim:";
/// What every disclosure shows, so that none hides that it has expired.
const ALWAYS: [&str; 6] = [
    "issuer",
    "issuanceDate",
    "expirationDate",
    "id",
    "type",
    "subject",
];

/// Discloses the named claims of a credential, with its issuer, subject,
/// type, identifier and dates.
///
/// # Errors
///
/// [`ProofError::Malformed`] when the credential has no such claim.
pub fn disclose(credential: &SignedRecord, claims: &[&str]) -> Result<Disclosure, ProofError> {
    let claims: Vec<String> = claims.iter().map(|name| format!("{CLAIM}{name}")).collect();
    let mut names = ALWAYS.to_vec();
    names.extend(claims.iter().map(String::as_str));
    credential.disclose(&names).map_err(malformed)
}

/// A credential of which some claims were disclosed and hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisclosedCredential {
    /// The issuer, and the key it signed with.
    pub proof: VerifiedProof,
    /// The identifier of the credential.
    pub id: Option<String>,
    /// The types of the credential.
    pub credential_type: Vec<String>,
    /// Whom the claims are about.
    pub subject: String,
    /// The disclosed claims.
    pub claims: BTreeMap<String, String>,
    /// How many claims were not disclosed.
    pub hidden_claims: usize,
}

/// Checks that a trusted key of the issuer signed the credential that these
/// fields come from, and that it is valid at the time `at`.
///
/// # Errors
///
/// The [`ProofError`] that names what does not hold.
pub fn verify_disclosure(
    disclosure: &Disclosure,
    trust: &CredentialTrust,
    at: DateTime<Utc>,
) -> Result<DisclosedCredential, ProofError> {
    let signer = disclosure.root().signer();
    // The issuer is only a claim until the signature of one of its keys has
    // been checked, which is what happens next.
    let shown = disclosure
        .field_proofs()
        .iter()
        .find(|field| field.name() == "issuer")
        .ok_or_else(|| malformed("the issuer is not disclosed"))?;
    let issuer: String = serde_json::from_slice(shown.value()).map_err(malformed)?;
    let (name, method) = trust
        .methods
        .iter()
        .find(|(_, entry)| {
            entry.controller == issuer && entry.key == signer && entry.may_sign_for(ASSERTION)
        })
        .ok_or_else(|| ProofError::UntrustedMethod {
            controller: issuer.clone(),
            method: signer.to_string(),
        })?;
    let verified = disclosure
        .verify(
            &method.store,
            SystemTime::from(at),
            crypto_contexts::DISCLOSABLE_CREDENTIAL,
        )
        .map_err(refused)?;
    let field = |name: &str| {
        verified
            .get(name)
            .ok_or_else(|| malformed(format!("{name} is not disclosed")))
    };
    fn parse<T: serde::de::DeserializeOwned>(value: &[u8]) -> Result<T, ProofError> {
        serde_json::from_slice(value).map_err(malformed)
    }
    check_period(
        parse(field("issuanceDate")?)?,
        parse(field("expirationDate")?)?,
        at,
    )?;
    let mut claims = BTreeMap::new();
    for (_, name, value) in verified.fields() {
        if let Some(name) = name.strip_prefix(CLAIM) {
            claims.insert(name.to_string(), parse(value)?);
        }
    }
    let fields = usize::try_from(verified.field_count()).unwrap_or(usize::MAX);
    Ok(DisclosedCredential {
        id: parse(field("id")?)?,
        credential_type: parse(field("type")?)?,
        subject: parse(field("subject")?)?,
        hidden_claims: fields.saturating_sub(ALWAYS.len() + claims.len()),
        claims,
        proof: VerifiedProof {
            controller: issuer,
            method: name.clone(),
            key: signer,
        },
    })
}

/// What a presentation whose proofs all hold has shown.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedPresentation {
    /// The proof of the holder.
    pub holder: VerifiedProof,
    /// The proof of each credential, in their order.
    pub credentials: Vec<VerifiedProof>,
}

impl VerifiablePresentation {
    /// Signs the presentation for its holder. A proof it has is replaced.
    ///
    /// # Errors
    ///
    /// As [`VerifiableCredential::sign_with`].
    pub fn sign_with(
        mut self,
        signer: &dyn Signer,
        method: &str,
        created: DateTime<Utc>,
    ) -> Result<Self, ProofError> {
        let document = unsigned_presentation(&self)?;
        self.proof = Some(make(document, PRESENTED, signer, method, created)?);
        Ok(self)
    }

    /// Signs the presentation for its holder as the answer to a request. A
    /// proof it has is replaced.
    ///
    /// Only [`Self::verify_answer`] with the same request accepts it.
    ///
    /// # Errors
    ///
    /// As [`VerifiableCredential::sign_with`].
    pub fn sign_answer(
        mut self,
        request: &PresentationRequest,
        signer: &dyn Signer,
        method: &str,
        created: DateTime<Utc>,
    ) -> Result<Self, ProofError> {
        let document = request.bind(unsigned_presentation(&self)?);
        self.proof = Some(make(document, ANSWERED, signer, method, created)?);
        Ok(self)
    }

    /// Checks that the holder signed the presentation as the answer to this
    /// request, and the proof of every credential.
    ///
    /// Whether the holder is the subject of the credentials is not checked.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_with`]; a proof of [`Self::sign_with`] is
    /// [`ProofError::UnsupportedType`] here.
    pub fn verify_answer(
        &self,
        request: &PresentationRequest,
        trust: &CredentialTrust,
        at: DateTime<Utc>,
    ) -> Result<VerifiedPresentation, ProofError> {
        let document = request.bind(unsigned_presentation(self)?);
        self.verify_as(document, ANSWERED, trust, at)
    }

    /// Checks the proof of the holder and that of every credential.
    ///
    /// The proof says nothing about whom the presentation was made for or
    /// how often it was shown (see [`Self::verify_answer`] for that), nor
    /// whether the holder is the subject of the credentials.
    ///
    /// # Errors
    ///
    /// The first [`ProofError`]; a presentation without credentials is
    /// [`ProofError::Malformed`].
    pub fn verify_with(
        &self,
        trust: &CredentialTrust,
        at: DateTime<Utc>,
    ) -> Result<VerifiedPresentation, ProofError> {
        self.verify_as(unsigned_presentation(self)?, PRESENTED, trust, at)
    }

    fn verify_as(
        &self,
        document: Value,
        usage: Use,
        trust: &CredentialTrust,
        at: DateTime<Utc>,
    ) -> Result<VerifiedPresentation, ProofError> {
        if self.verifiable_credential.is_empty() {
            return Err(malformed("the presentation has no credentials"));
        }
        let proof = self.proof.as_ref();
        Ok(VerifiedPresentation {
            holder: check(document, proof, usage, &self.holder, trust, at)?,
            credentials: self
                .verifiable_credential
                .iter()
                .map(|credential| credential.verify_with(trust, at))
                .collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verifiable::{CredentialRegistry, CredentialSubject};
    use chrono::{Duration, TimeZone};
    use legalis_crypto::sign::SigningKey;
    use proptest::prelude::*;

    const ISSUER: &str = "did:web:justice.example";
    const METHOD: &str = "did:web:justice.example#key-1";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap()
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_ed25519_seed(&[seed; 32]).unwrap()
    }

    fn trust() -> CredentialTrust {
        let mut trust = CredentialTrust::new();
        trust
            .authorize(ISSUER, METHOD, key(1).public_key(), Validity::unbounded())
            .unwrap();
        trust
    }

    fn credential() -> VerifiableCredential {
        let mut subject = CredentialSubject::new("https://justice.example/statute/1");
        subject.add_claim("title", "Data Act");
        subject.add_claim("jurisdiction", "JP");
        let mut credential = VerifiableCredential::new(ISSUER, subject)
            .with_id("urn:credential:1")
            .with_expiration(now() + Duration::days(30));
        credential.issuance_date = now() - Duration::days(1);
        credential
    }

    fn signed() -> VerifiableCredential {
        credential().sign_with(&key(1), METHOD, now()).unwrap()
    }

    #[test]
    fn a_signed_credential_verifies_also_after_json() {
        let credential = VerifiableCredential::from_json(&signed().to_json().unwrap()).unwrap();
        let verified = credential.verify_with(&trust(), now()).unwrap();
        assert_eq!(verified.controller, ISSUER);
        assert_eq!(verified.key, key(1).key_id());
        // Without keys there is nothing to verify with.
        #[allow(deprecated)]
        let keyless = credential.verify();
        assert!(!keyless);
    }

    #[test]
    fn members_outside_of_the_proof_are_refused() {
        let json = signed().to_json().unwrap();
        let read = VerifiableCredential::from_json_strict(&json).unwrap();
        assert!(read.verify_with(&trust(), now()).is_ok());
        for more in ["{\"note\": 1,", "{\"issuer\": \"x\","] {
            let changed = json.replacen('{', more, 1);
            assert!(VerifiableCredential::from_json_strict(&changed).is_err());
        }
    }

    #[test]
    fn every_change_is_noticed() {
        type Change = fn(&mut VerifiableCredential);
        let changes: [Change; 11] = [
            |c| c.context.push("urn:x".into()),
            |c| c.id = None,
            |c| c.credential_type.push("X".into()),
            |c| c.issuance_date -= Duration::nanoseconds(1),
            |c| c.expiration_date = None,
            |c| c.credential_subject.id.push('x'),
            |c| c.credential_subject.add_claim("title", "Data act"),
            |c| c.credential_subject.add_claim("more", ""),
            |c| c.proof.as_mut().unwrap().created -= Duration::seconds(1),
            |c| c.proof.as_mut().unwrap().proof_purpose = AUTHENTICATION.into(),
            |c| c.issuer.push('x'),
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut credential = signed();
            change(&mut credential);
            assert!(
                credential.verify_with(&trust(), now()).is_err(),
                "change {i}"
            );
        }
    }

    #[test]
    fn only_a_key_of_the_issuer_counts() {
        // Another key under the name of the issuer's.
        let forged = credential().sign_with(&key(2), METHOD, now()).unwrap();
        assert!(matches!(
            forged.verify_with(&trust(), now()),
            Err(ProofError::Refused(_))
        ));
        // A trusted key, but of somebody else.
        let mut trust = trust();
        let other = "did:web:other.example";
        let method = "did:web:other.example#k";
        trust
            .authorize(other, method, key(2).public_key(), Validity::unbounded())
            .unwrap();
        let foreign = credential().sign_with(&key(2), method, now()).unwrap();
        assert!(matches!(
            foreign.verify_with(&trust, now()),
            Err(ProofError::UntrustedMethod { .. })
        ));
        assert!(
            trust
                .authorize(other, METHOD, key(3).public_key(), Validity::unbounded())
                .is_err(),
            "a method of the issuer cannot be given to another one"
        );
    }

    #[test]
    fn times_are_checked() {
        let credential = signed();
        let trust = trust();
        assert_eq!(
            credential.verify_with(&trust, now() + Duration::days(30)),
            Err(ProofError::Expired(now() + Duration::days(30)))
        );
        assert!(matches!(
            credential.verify_with(&trust, now() - Duration::hours(1)),
            Err(ProofError::NotYetValid(_))
        ));
        let mut revoked = self::trust();
        revoked.revoke(METHOD, now() + Duration::days(1)).unwrap();
        assert!(credential.verify_with(&revoked, now()).is_ok());
        assert!(
            credential
                .verify_with(&revoked, now() + Duration::days(2))
                .is_err()
        );
    }

    #[test]
    fn other_cryptosuites_are_named_as_unsupported() {
        let mut credential = signed();
        credential.proof.as_mut().unwrap().proof_type = "Ed25519Signature2020".into();
        let error = credential.verify_with(&trust(), now()).unwrap_err();
        assert!(LodError::from(error).is_unsupported());
        credential.proof = None;
        assert_eq!(
            credential.verify_with(&trust(), now()),
            Err(ProofError::Missing)
        );
    }

    #[test]
    fn a_claim_cannot_replace_the_subject() {
        let mut credential = credential();
        credential.credential_subject.add_claim("id", "did:x:other");
        assert!(matches!(
            credential.sign_with(&key(1), METHOD, now()),
            Err(ProofError::Malformed(_))
        ));
    }

    #[test]
    fn a_did_key_brings_its_own_key() {
        let did = DidKey::from_public_key(key(7).public_key()).unwrap();
        let mut trust = trust();
        let method = trust.authorize_did_key(&did).unwrap();
        let mut presentation = VerifiablePresentation::new(did.to_uri());
        assert!(
            presentation.verify_with(&trust, now()).is_err(),
            "nothing is presented"
        );
        presentation.add_credential(signed());
        assert_eq!(
            presentation.verify_with(&trust, now()),
            Err(ProofError::Missing)
        );
        let presentation = presentation.sign_with(&key(7), &method, now()).unwrap();
        let verified = presentation.verify_with(&trust, now()).unwrap();
        assert_eq!(verified.holder.controller, did.to_uri());
        assert_eq!(verified.credentials.len(), 1);

        let mut swapped = presentation.clone();
        swapped.verifiable_credential[0].expiration_date = None;
        assert!(swapped.verify_with(&trust, now()).is_err());
        let mut other_holder = presentation;
        other_holder.holder = ISSUER.into();
        assert!(other_holder.verify_with(&trust, now()).is_err());
    }

    #[test]
    fn an_answer_holds_for_its_request_only() {
        let did = DidKey::from_public_key(key(7).public_key()).unwrap();
        let mut trust = trust();
        let method = trust.authorize_did_key(&did).unwrap();
        let mut presentation = VerifiablePresentation::new(did.to_uri());
        presentation.add_credential(signed());
        let ask = |challenge: &str, domain: &str| {
            PresentationRequest::with_challenge(challenge, domain).unwrap()
        };
        let request = ask("c1", "court.example");
        let answer = presentation
            .clone()
            .sign_answer(&request, &key(7), &method, now())
            .unwrap();
        let verified = answer.verify_answer(&request, &trust, now()).unwrap();
        assert_eq!(verified.holder.method, method);
        for other in [ask("c2", "court.example"), ask("c1", "other.example")] {
            assert!(matches!(
                answer.verify_answer(&other, &trust, now()),
                Err(ProofError::Refused(_))
            ));
        }
        // Neither kind of proof passes for the other one.
        assert!(answer.verify_with(&trust, now()).is_err());
        let mut renamed = answer.clone();
        renamed.proof.as_mut().unwrap().proof_type = PROOF_TYPE.into();
        assert!(renamed.verify_with(&trust, now()).is_err());
        let unasked = presentation
            .clone()
            .sign_with(&key(7), &method, now())
            .unwrap();
        assert!(unasked.verify_answer(&request, &trust, now()).is_err());
        // Another key than that of the holder.
        let forged = presentation
            .sign_answer(&request, &key(8), &method, now())
            .unwrap();
        assert!(forged.verify_answer(&request, &trust, now()).is_err());

        assert!(PresentationRequest::with_challenge("", "x").is_err());
        let (a, b) = (
            PresentationRequest::new("x").unwrap(),
            PresentationRequest::new("x").unwrap(),
        );
        assert_ne!(a.challenge(), b.challenge());
    }

    #[test]
    fn claims_are_disclosed_one_by_one() {
        let record = credential().sign_disclosable(&key(1)).unwrap();
        let disclosure = disclose(&record, &["title"]).unwrap();
        let bytes = disclosure.to_bytes();
        assert!(
            !bytes.windows(12).any(|window| window == b"jurisdiction"),
            "the hidden claim is not even named"
        );
        let disclosure = Disclosure::from_bytes(&bytes).unwrap();
        let shown = verify_disclosure(&disclosure, &trust(), now()).unwrap();
        assert_eq!(shown.claims["title"], "Data Act");
        assert_eq!((shown.claims.len(), shown.hidden_claims), (1, 1));
        assert_eq!(shown.proof.method, METHOD);

        assert!(disclose(&record, &["no such claim"]).is_err());
        assert!(matches!(
            verify_disclosure(&disclosure, &trust(), now() + Duration::days(31)),
            Err(ProofError::Expired(_))
        ));
        assert!(verify_disclosure(&disclosure, &CredentialTrust::new(), now()).is_err());
        let forged = credential().sign_disclosable(&key(2)).unwrap();
        let forged = disclose(&forged, &["title"]).unwrap();
        assert!(verify_disclosure(&forged, &trust(), now()).is_err());
        // The date of expiry cannot be left out.
        let hiding = record.disclose(&["issuer", "issuanceDate"]).unwrap();
        assert!(matches!(
            verify_disclosure(&hiding, &trust(), now()),
            Err(ProofError::Malformed(_))
        ));
    }

    #[test]
    fn a_registry_finds_the_verified_ones() {
        let mut registry = CredentialRegistry::new();
        registry.register(signed()).unwrap();
        registry
            .register(credential().with_id("urn:unsigned"))
            .unwrap();
        let verified = registry.filter_verified(&trust(), now());
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].id.as_deref(), Some("urn:credential:1"));
    }

    #[test]
    fn a_proof_value_has_one_spelling() {
        let credential = signed();
        let value = credential.proof.as_ref().unwrap().proof_value.clone();
        let (base, bytes) = multibase_decode(&value).unwrap();
        assert_eq!(base, Multibase::Base64Url);
        for base in [
            Multibase::Base64UrlPad,
            Multibase::Base58Btc,
            Multibase::Base16Lower,
        ] {
            let mut other = credential.clone();
            other.proof.as_mut().unwrap().proof_value = base.encode(&bytes);
            assert!(
                matches!(
                    other.verify_with(&trust(), now()),
                    Err(ProofError::Malformed(_))
                ),
                "{base:?}"
            );
        }
        assert!(credential.verify_with(&trust(), now()).is_ok());
    }

    /// Every byte of a signed credential replaced by every printable one.
    #[test]
    fn no_changed_byte_verifies() {
        let json = signed().to_json().unwrap();
        let own: Value = serde_json::from_str(&json).unwrap();
        let (trust, now) = (trust(), now());
        let mut accepted = Vec::new();
        let mut text = json.clone().into_bytes();
        for at in 0..text.len() {
            let original = text[at];
            for byte in (0x20..0x7f).filter(|byte| *byte != original) {
                text[at] = byte;
                if let Ok(credential) =
                    VerifiableCredential::from_json(std::str::from_utf8(&text).unwrap())
                    && credential.verify_with(&trust, now).is_ok()
                    && serde_json::to_value(&credential).unwrap() != own
                {
                    accepted.push((at, char::from(original), char::from(byte)));
                }
            }
            text[at] = original;
        }
        assert_eq!(accepted, [], "{json}");
    }

    proptest! {
        #[test]
        fn changed_bytes_never_verify_or_panic(at in any::<prop::sample::Index>(), byte in 0x20u8..0x7f) {
            let json = signed().to_json().unwrap();
            let mut changed = json.clone().into_bytes();
            let at = at.index(changed.len());
            changed[at] = byte;
            if let Ok(credential) = VerifiableCredential::from_json(&String::from_utf8(changed).unwrap())
                && credential.verify_with(&trust(), now()).is_ok()
            {
                // Only a change of the layout can go unnoticed.
                let own: Value = serde_json::from_str(&json).unwrap();
                prop_assert_eq!(serde_json::to_value(&credential).unwrap(), own);
            }
        }
    }
}
