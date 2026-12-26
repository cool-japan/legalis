//! Credentials and presentations with Data Integrity proofs.

use super::proof::{check_proof, instant, split, text};
use super::rdf::{canonical_n_quads, check_members};
use super::{
    CREDENTIALS_V1, CREDENTIALS_V2, ContextSet, DATA_INTEGRITY_V2, Ed25519ProofSigner,
    ProofOptions, add_proof,
};
use crate::credential_proof::{
    CredentialTrust, PresentationRequest, ProofError, VerifiedProof, malformed, refused,
    unsigned_credential,
};
use crate::verifiable::VerifiableCredential;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

/// Most credentials in one presentation.
const MAX_CREDENTIALS: usize = 64;

/// Members of a credential that ask the verifier for more than this module
/// does.
const NOT_CHECKED: [&str; 5] = [
    "credentialStatus",
    "credentialSchema",
    "evidence",
    "refreshService",
    "termsOfUse",
];

const VOCABULARY: &str = "https://www.w3.org/2018/credentials#";

/// The members, besides [`NOT_CHECKED`], that a verifier or its caller reads.
const READ: [&str; 8] = [
    "issuer",
    "validFrom",
    "validUntil",
    "issuanceDate",
    "expirationDate",
    "credentialSubject",
    "holder",
    "verifiableCredential",
];

/// Checks that nothing which decides about a credential or presentation is
/// written so that it would not be seen; see [`check_members`]. The document
/// is one without its proofs.
pub(super) fn check_names(document: &Value, contexts: &ContextSet) -> Result<(), ProofError> {
    let kinds = ["VerifiableCredential", "VerifiablePresentation"];
    if !each(document.get("type"))
        .into_iter()
        .any(|named| kinds.iter().any(|kind| named == kind))
    {
        return Ok(());
    }
    let iris: Vec<(&str, String)> = READ
        .into_iter()
        .chain(NOT_CHECKED)
        .map(|name| (name, format!("{VOCABULARY}{name}")))
        .chain([("proof", "https://w3id.org/security#proof".to_string())])
        .collect();
    let names: Vec<(&str, &str)> = iris
        .iter()
        .map(|(name, iri)| (*name, iri.as_str()))
        .collect();
    check_members(document, &names, contexts)
}

/// A credential whose proofs hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedCredential {
    /// The issuer, who signed it.
    pub issuer: String,
    /// Every proof, in the order of the document.
    pub proofs: Vec<VerifiedProof>,
    /// The identifiers of the subjects; a subject without one is left out.
    pub subjects: Vec<String>,
    /// Members that are signed but whose meaning was not checked, such as
    /// `credentialStatus`.
    pub not_checked: Vec<String>,
}

/// A presentation whose proofs all hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedPresentationDocument {
    /// The proof of the holder.
    pub holder: VerifiedProof,
    /// The credentials, in the order of the document. Compare their
    /// subjects with the holder where only the subject may present them.
    pub credentials: Vec<VerifiedCredential>,
}

/// Checks documents against the keys that may sign for issuers and holders.
#[derive(Debug, Clone, Copy)]
pub struct DocumentVerifier<'a> {
    trust: &'a CredentialTrust,
    contexts: &'a ContextSet,
    accept_unchecked_status: bool,
}

fn members(document: &Value) -> Result<&Map<String, Value>, ProofError> {
    document
        .as_object()
        .ok_or_else(|| malformed("the document is no JSON object"))
}

/// One value, or each of a list.
fn each(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(one) => vec![one],
    }
}

/// The identifier of a member that is one, or an object with one.
fn identifier(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("id").or_else(|| value.get("@id"))?.as_str())
}

fn check_shape(document: &Map<String, Value>, kind: &str) -> Result<(), ProofError> {
    let contexts = each(document.get("@context"));
    if !contexts
        .first()
        .is_some_and(|first| *first == CREDENTIALS_V1 || *first == CREDENTIALS_V2)
    {
        return Err(malformed(
            "the first context is not that of the credentials data model",
        ));
    }
    if !each(document.get("type"))
        .into_iter()
        .any(|named| named == kind)
    {
        return Err(malformed(format!("the document is no {kind}")));
    }
    Ok(())
}

/// A credential in a presentation begins with a context of its own, so what
/// expansion drops of it is only seen when it is looked at by itself.
pub(super) fn check_embedded(document: &Value, contexts: &ContextSet) -> Result<(), ProofError> {
    let credentials = each(document.get("verifiableCredential"));
    if credentials.len() > MAX_CREDENTIALS {
        return Err(malformed("too many credentials"));
    }
    for credential in credentials {
        check_shape(members(credential)?, "VerifiableCredential")?;
        canonical_n_quads(credential, contexts)?;
    }
    Ok(())
}

impl<'a> DocumentVerifier<'a> {
    /// A verifier for these keys and contexts.
    #[must_use]
    pub fn new(trust: &'a CredentialTrust, contexts: &'a ContextSet) -> Self {
        Self {
            trust,
            contexts,
            accept_unchecked_status: false,
        }
    }

    /// Accepts credentials with a `credentialStatus`, by which an issuer
    /// can withdraw them. The status is not looked up: you have to do that,
    /// for each credential whose [`VerifiedCredential::not_checked`] names
    /// it. Without this call they are refused.
    #[must_use]
    pub fn accept_unchecked_status(mut self) -> Self {
        self.accept_unchecked_status = true;
        self
    }

    /// Checks one proof for its purpose, time, key and signature.
    fn check(
        &self,
        unsecured: &Value,
        proof: &Map<String, Value>,
        proofs: &[Map<String, Value>],
        purpose: &str,
        at: DateTime<Utc>,
    ) -> Result<VerifiedProof, ProofError> {
        let method = text(proof, "verificationMethod")?;
        let controller = method.split('#').next().unwrap_or_default();
        let made_for = text(proof, "proofPurpose")?;
        if made_for != purpose {
            return Err(refused(format!(
                "it was made for {made_for:?}, not for {purpose:?}"
            )));
        }
        if let Some(created) = instant(proof, "created")?
            && created > at
        {
            return Err(ProofError::NotYetValid(created));
        }
        if let Some(expires) = instant(proof, "expires")?
            && expires <= at
        {
            return Err(ProofError::Expired(expires));
        }
        let (key, public_key) = self.trust.usable_key(controller, method, purpose, at)?;
        check_proof(unsecured, proof, proofs, self.contexts, public_key)?;
        Ok(VerifiedProof {
            controller: controller.to_string(),
            method: method.to_string(),
            key,
        })
    }

    /// Checks a credential at the time `at`: all of its proofs, one of which
    /// has to be of the issuer, and its period of validity.
    ///
    /// # Errors
    ///
    /// The [`ProofError`] that names what does not hold.
    /// [`ProofError::StatusNotChecked`] for a credential with a
    /// `credentialStatus`, unless [`Self::accept_unchecked_status`] was
    /// called.
    pub fn verify_credential(
        &self,
        credential: &Value,
        at: DateTime<Utc>,
    ) -> Result<VerifiedCredential, ProofError> {
        let document = members(credential)?;
        check_shape(document, "VerifiableCredential")?;
        let (unsecured, proofs) = split(credential)?;
        if proofs.is_empty() {
            return Err(ProofError::Missing);
        }
        check_names(&unsecured, self.contexts)?;
        let issuer = document
            .get("issuer")
            .and_then(identifier)
            .ok_or_else(|| malformed("the credential has no issuer"))?;
        let subjects = each(document.get("credentialSubject"));
        if subjects.is_empty() {
            return Err(malformed("the credential has no subject"));
        }
        for name in ["issuanceDate", "validFrom"] {
            if let Some(start) = instant(document, name)?
                && start > at
            {
                return Err(ProofError::NotYetValid(start));
            }
        }
        for name in ["expirationDate", "validUntil"] {
            if let Some(end) = instant(document, name)?
                && end <= at
            {
                return Err(ProofError::Expired(end));
            }
        }
        if document.contains_key("credentialStatus") && !self.accept_unchecked_status {
            return Err(ProofError::StatusNotChecked);
        }
        let verified = proofs
            .iter()
            .map(|proof| self.check(&unsecured, proof, &proofs, "assertionMethod", at))
            .collect::<Result<Vec<_>, _>>()?;
        if !verified.iter().any(|proof| proof.controller == issuer) {
            return Err(ProofError::UntrustedMethod {
                controller: issuer.to_string(),
                method: verified
                    .into_iter()
                    .map(|proof| proof.method)
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        }
        Ok(VerifiedCredential {
            issuer: issuer.to_string(),
            proofs: verified,
            subjects: subjects
                .into_iter()
                .filter_map(identifier)
                .map(String::from)
                .collect(),
            not_checked: NOT_CHECKED
                .into_iter()
                .filter(|name| document.contains_key(*name))
                .map(String::from)
                .collect(),
        })
    }

    /// Checks a presentation at the time `at`: that its holder signed it as
    /// the answer to `request`, and every credential in it.
    ///
    /// # Errors
    ///
    /// The first [`ProofError`]. A presentation without credentials or with
    /// other than one proof is [`ProofError::Malformed`].
    pub fn verify_presentation(
        &self,
        presentation: &Value,
        request: &PresentationRequest,
        at: DateTime<Utc>,
    ) -> Result<VerifiedPresentationDocument, ProofError> {
        let document = members(presentation)?;
        check_shape(document, "VerifiablePresentation")?;
        let (unsecured, proofs) = split(presentation)?;
        check_names(&unsecured, self.contexts)?;
        let holder = document
            .get("holder")
            .and_then(identifier)
            .ok_or_else(|| malformed("the presentation has no holder"))?;
        let credentials = each(document.get("verifiableCredential"));
        if credentials.is_empty() {
            return Err(malformed("the presentation has no credentials"));
        }
        let proof = match proofs.as_slice() {
            [] => return Err(ProofError::Missing),
            [proof] => proof,
            _ => return Err(malformed("the presentation has several proofs")),
        };
        if proof.get("challenge").and_then(Value::as_str) != Some(request.challenge()) {
            return Err(refused("it does not answer this challenge"));
        }
        if proof.get("domain").and_then(Value::as_str) != Some(request.domain()) {
            return Err(refused("it was made for another verifier"));
        }
        check_embedded(&unsecured, self.contexts)?;
        let verified = self.check(&unsecured, proof, &proofs, "authentication", at)?;
        if verified.controller != holder {
            return Err(ProofError::UntrustedMethod {
                controller: holder.to_string(),
                method: verified.method,
            });
        }
        Ok(VerifiedPresentationDocument {
            holder: verified,
            credentials: credentials
                .into_iter()
                .map(|credential| self.verify_credential(credential, at))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl VerifiableCredential {
    /// The credential as a JSON document with a W3C proof of its issuer; see
    /// [`crate::data_integrity`]. A proof the credential has is left out.
    ///
    /// The context of Data Integrity proofs is added where version 1.1 of
    /// the data model needs it.
    ///
    /// # Errors
    ///
    /// As [`add_proof`], for a claim whose name cannot be part of an IRI
    /// for instance.
    pub fn sign_data_integrity(
        &self,
        signer: &dyn Ed25519ProofSigner,
        method: &str,
        created: DateTime<Utc>,
        contexts: &ContextSet,
    ) -> Result<Value, ProofError> {
        let mut document = unsigned_credential(self)?;
        if let Some(members) = document.as_object_mut() {
            members.retain(|_, member| !member.is_null());
            if let Some(Value::Array(named)) = members.get_mut("@context")
                && !named.iter().any(|url| url == CREDENTIALS_V2)
                && !named.iter().any(|url| url == DATA_INTEGRITY_V2)
            {
                named.insert(named.len().min(1), json!(DATA_INTEGRITY_V2));
            }
        }
        let options = ProofOptions::assertion(method).created(created);
        add_proof(&document, &options, contexts, signer)
    }
}
