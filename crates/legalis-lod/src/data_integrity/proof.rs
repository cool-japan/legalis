//! Making and checking one proof (*Data Integrity EdDSA Cryptosuites v1.0*,
//! section 3.2).

use super::ContextSet;
use super::rdf::{canonical_n_quads, check_members};
use crate::credential_proof::{ProofError, malformed, refused};
use chrono::{DateTime, SecondsFormat, Utc};
use legalis_crypto::external::{
    ExternalKeyPolicy, ExternalPublicKey, ExternalScheme, RawEd25519Signer,
};
use legalis_crypto::hash::sha256;
use legalis_crypto::multiformats::{Multibase, multibase_decode};
use legalis_crypto::sign::{PublicKey, SignatureAlgorithm};
use serde_json::{Map, Value, json};

/// The type of a Data Integrity proof.
pub const PROOF_TYPE: &str = "DataIntegrityProof";
/// The cryptosuite implemented here.
pub const CRYPTOSUITE: &str = "eddsa-rdfc-2022";

/// Most proofs of one document.
pub(super) const MAX_PROOFS: usize = 16;

/// The members of a proof that decide whether it holds, with their IRIs.
const MEMBERS: [(&str, &str); 7] = [
    ("created", "http://purl.org/dc/terms/created"),
    ("expires", "https://w3id.org/security#expiration"),
    ("challenge", "https://w3id.org/security#challenge"),
    ("domain", "https://w3id.org/security#domain"),
    ("previousProof", "https://w3id.org/security#previousProof"),
    ("proofPurpose", "https://w3id.org/security#proofPurpose"),
    (
        "verificationMethod",
        "https://w3id.org/security#verificationMethod",
    ),
];

/// Makes the Ed25519 signatures (RFC 8032) of the suite.
pub trait Ed25519ProofSigner {
    /// The public key.
    fn public_key(&self) -> [u8; 32];

    /// Signs exactly these bytes.
    ///
    /// # Errors
    ///
    /// [`ProofError::Refused`] when the key cannot be used.
    fn sign(&self, message: &[u8]) -> Result<[u8; 64], ProofError>;
}

impl Ed25519ProofSigner for RawEd25519Signer {
    fn public_key(&self) -> [u8; 32] {
        RawEd25519Signer::public_key(self)
    }

    fn sign(&self, message: &[u8]) -> Result<[u8; 64], ProofError> {
        RawEd25519Signer::sign(self, message).map_err(refused)
    }
}

/// What a proof says about itself; all of it is signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofOptions {
    members: Map<String, Value>,
}

fn time(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

impl ProofOptions {
    fn new(method: &str, purpose: &str) -> Self {
        let mut members = Map::new();
        for (name, value) in [
            ("type", PROOF_TYPE),
            ("cryptosuite", CRYPTOSUITE),
            ("verificationMethod", method),
            ("proofPurpose", purpose),
        ] {
            members.insert(name.to_string(), json!(value));
        }
        Self { members }
    }

    fn with(mut self, name: &str, value: Value) -> Self {
        self.members.insert(name.to_string(), value);
        self
    }

    /// A proof of an issuer, made with the key called `method`.
    #[must_use]
    pub fn assertion(method: &str) -> Self {
        Self::new(method, "assertionMethod")
    }

    /// A proof of a holder who answers the `challenge` of the verifier
    /// `domain`.
    #[must_use]
    pub fn authentication(method: &str, challenge: &str, domain: &str) -> Self {
        Self::new(method, "authentication")
            .with("challenge", json!(challenge))
            .with("domain", json!(domain))
    }

    /// When the proof was made.
    #[must_use]
    pub fn created(self, at: DateTime<Utc>) -> Self {
        self.with("created", time(at))
    }

    /// When the proof stops being valid.
    #[must_use]
    pub fn expires(self, at: DateTime<Utc>) -> Self {
        self.with("expires", time(at))
    }

    /// The identifier of the proof, an absolute IRI.
    #[must_use]
    pub fn id(self, id: &str) -> Self {
        self.with("id", json!(id))
    }

    /// The identifiers of earlier proofs of the document that this one
    /// signs as well (a proof chain).
    #[must_use]
    pub fn previous_proofs(self, ids: &[&str]) -> Self {
        self.with("previousProof", json!(ids))
    }
}

/// The proofs of a document, and the document without them.
pub(super) fn split(document: &Value) -> Result<(Value, Vec<Map<String, Value>>), ProofError> {
    let mut document = document.clone();
    let members = document
        .as_object_mut()
        .ok_or_else(|| malformed("the document is no JSON object"))?;
    let proofs = match members.remove("proof") {
        None => Vec::new(),
        Some(Value::Array(proofs)) => proofs,
        Some(proof) => vec![proof],
    };
    if proofs.len() > MAX_PROOFS {
        return Err(malformed("too many proofs"));
    }
    let proofs = proofs
        .into_iter()
        .map(|proof| match proof {
            Value::Object(members) => Ok(members),
            _ => Err(malformed("a proof that is no JSON object")),
        })
        .collect::<Result<_, _>>()?;
    Ok((document, proofs))
}

pub(super) fn text<'a>(proof: &'a Map<String, Value>, name: &str) -> Result<&'a str, ProofError> {
    proof
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| malformed(format!("the proof has no {name}")))
}

/// An optional time of a document or proof, which must have a time zone.
pub(super) fn instant(
    members: &Map<String, Value>,
    name: &str,
) -> Result<Option<DateTime<Utc>>, ProofError> {
    members
        .get(name)
        .map(|value| {
            value
                .as_str()
                .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&Utc))
                .ok_or_else(|| malformed(format!("{name}: {value} is no time")))
        })
        .transpose()
}

fn check_suite(proof: &Map<String, Value>) -> Result<(), ProofError> {
    let kind = text(proof, "type")?;
    if kind != PROOF_TYPE {
        return Err(ProofError::UnsupportedType(kind.to_string()));
    }
    let suite = text(proof, "cryptosuite")?;
    if suite != CRYPTOSUITE {
        return Err(ProofError::UnsupportedType(format!("{kind} ({suite})")));
    }
    instant(proof, "created")?;
    instant(proof, "expires")?;
    Ok(())
}

/// The bytes that are signed: the hash of the proof without its value, then
/// that of the document. `others` are the other proofs of the document, of
/// which a proof with `previousProof` signs some.
pub(super) fn hash_data(
    document: &Value,
    proof: &Map<String, Value>,
    others: &[Map<String, Value>],
    contexts: &ContextSet,
) -> Result<Vec<u8>, ProofError> {
    check_suite(proof)?;
    let context = document
        .get("@context")
        .ok_or_else(|| malformed("the document has no @context"))?;
    let mut options = proof.clone();
    options.remove("proofValue");
    // The context of the document takes the place of one of the proof, which
    // would therefore not be signed.
    if let Some(own) = options.insert("@context".to_string(), context.clone())
        && own != *context
    {
        return Err(malformed("the proof has another @context"));
    }
    let mut document = document.clone();
    let previous = match proof.get("previousProof") {
        None => Vec::new(),
        Some(Value::Array(ids)) => ids.iter().collect(),
        Some(id) => vec![id],
    };
    if !previous.is_empty() {
        let mut signed = Vec::new();
        for id in previous {
            let mut named = others
                .iter()
                .filter(|other| other.get("id") == Some(id) && *other != proof);
            match (named.next(), named.next()) {
                (Some(one), None) => signed.push(Value::Object(one.clone())),
                _ => return Err(malformed(format!("no single proof has the id {id}"))),
            }
        }
        if let Some(members) = document.as_object_mut() {
            members.insert("proof".to_string(), Value::Array(signed));
        }
    }
    let options = Value::Object(options);
    check_members(&options, &MEMBERS, contexts)?;
    let mut hashes = Vec::with_capacity(64);
    for part in [&options, &document] {
        let quads = canonical_n_quads(part, contexts)?;
        hashes.extend_from_slice(sha256(quads.as_bytes()).as_bytes());
    }
    Ok(hashes)
}

/// Signs a JSON-LD document. Proofs it has stay (a proof set).
///
/// The result is the document with one more proof. The new proof is
/// checked before it is returned.
///
/// # Errors
///
/// [`ProofError::Malformed`] when a part of the document would not be
/// covered by the signature (see the [module](super)), and
/// [`ProofError::Refused`] when the signer fails.
pub fn add_proof(
    document: &Value,
    options: &ProofOptions,
    contexts: &ContextSet,
    signer: &dyn Ed25519ProofSigner,
) -> Result<Value, ProofError> {
    let (unsecured, mut proofs) = split(document)?;
    if proofs.len() >= MAX_PROOFS {
        return Err(malformed("too many proofs"));
    }
    super::documents::check_embedded(&unsecured, contexts)?;
    super::documents::check_names(&unsecured, contexts)?;
    let mut proof = options.members.clone();
    let message = hash_data(&unsecured, &proof, &proofs, contexts)?;
    let signature = signer.sign(&message)?;
    check_signature(&signer.public_key(), &message, &signature)?;
    proof.insert(
        "proofValue".to_string(),
        json!(Multibase::Base58Btc.encode(&signature)),
    );
    proofs.push(proof);
    let mut secured = unsecured;
    if let Some(members) = secured.as_object_mut() {
        let mut proofs: Vec<Value> = proofs.into_iter().map(Value::Object).collect();
        let value = match proofs.len() {
            1 => proofs.remove(0),
            _ => Value::Array(proofs),
        };
        members.insert("proof".to_string(), value);
    }
    Ok(secured)
}

fn check_signature(key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), ProofError> {
    ExternalPublicKey::ed25519(key)
        .and_then(|key| {
            key.verify(
                &ExternalKeyPolicy::default(),
                &ExternalScheme::ed25519(),
                message,
                signature,
            )
        })
        .map_err(refused)
}

/// Checks the signature of one proof of a document with a key.
pub(super) fn check_proof(
    unsecured: &Value,
    proof: &Map<String, Value>,
    proofs: &[Map<String, Value>],
    contexts: &ContextSet,
    key: &PublicKey,
) -> Result<(), ProofError> {
    if key.algorithm() != SignatureAlgorithm::Ed25519 {
        return Err(refused(format!("{CRYPTOSUITE} needs an Ed25519 key")));
    }
    let message = hash_data(unsecured, proof, proofs, contexts)?;
    let (base, signature) = multibase_decode(text(proof, "proofValue")?).map_err(malformed)?;
    if base != Multibase::Base58Btc || signature.len() != 64 {
        return Err(malformed(
            "the proof value is no base58btc text of 64 bytes",
        ));
    }
    check_signature(key.material(), &message, &signature)
}

/// Checks that `key` made the only proof of a document.
///
/// This says nothing about whose key it is, for which purpose the proof was
/// made, or whether the document is valid now; see
/// [`DocumentVerifier`](super::DocumentVerifier).
///
/// # Errors
///
/// [`ProofError::Missing`], [`ProofError::UnsupportedType`] for another
/// suite, [`ProofError::Malformed`] for a document of which a part is not
/// covered or that has several proofs, and [`ProofError::Refused`] when the
/// signature does not hold.
pub fn verify_proof(
    document: &Value,
    key: &PublicKey,
    contexts: &ContextSet,
) -> Result<(), ProofError> {
    let (unsecured, proofs) = split(document)?;
    let proof = match proofs.as_slice() {
        [] => return Err(ProofError::Missing),
        [proof] => proof,
        _ => return Err(malformed("the document has several proofs")),
    };
    super::documents::check_embedded(&unsecured, contexts)?;
    check_proof(&unsecured, proof, &proofs, contexts, key)
}
