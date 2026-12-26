//! DID documents in the JSON of the W3C (*Decentralized Identifiers v1.0*,
//! section 6.2), as other systems publish them.
//!
//! [`DidDocument::to_json`](crate::did::DidDocument::to_json) writes a format
//! of this crate, which is another one. A document that was read from
//! somebody says which keys may sign for a DID, and for what:
//! [`CredentialTrust::authorize_document`](crate::credential_proof::CredentialTrust::authorize_document)
//! takes it over.

use crate::LodError;
use crate::did::{Did, DidDocument, DidKey, ServiceEndpoint, VerificationMethod};
use chrono::{DateTime, Utc};
use legalis_crypto::encoding::{base58btc_decode, base64url_decode, base64url_encode};
use legalis_crypto::multiformats::{self, DidKeyType};
use legalis_crypto::sign::PublicKey;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// Most verification methods of a document.
const MAX_METHODS: usize = 256;

/// What a key may be used for (*DID Core*, section 5.3).
const RELATIONSHIPS: [&str; 5] = [
    "authentication",
    "assertionMethod",
    "keyAgreement",
    "capabilityInvocation",
    "capabilityDelegation",
];

/// Why a DID has no document.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DidError {
    /// The DID does not follow the syntax of its method.
    #[error("invalid DID: {0}")]
    InvalidDid(String),
    /// There is no such document.
    #[error("{0} has no document")]
    NotFound(String),
    /// No resolver is known for the method of the DID.
    #[error("DIDs of the method {0:?} cannot be resolved")]
    MethodNotSupported(String),
    /// The host of the DID is not one that may be asked.
    #[error("the host {0:?} may not be asked")]
    HostNotAllowed(String),
    /// What was found is not the document of the DID.
    #[error("invalid DID document: {0}")]
    InvalidDocument(String),
    /// The document could not be fetched; another attempt may succeed.
    #[error("the DID document could not be fetched: {0}")]
    Failed(String),
}

impl From<DidError> for LodError {
    fn from(error: DidError) -> Self {
        match error {
            DidError::InvalidDid(text) => Self::InvalidUri(text),
            DidError::MethodNotSupported(_) => Self::unsupported(error),
            other => Self::SerializationError(other.to_string()),
        }
    }
}

fn invalid(what: impl std::fmt::Display) -> DidError {
    DidError::InvalidDocument(what.to_string())
}

/// A key that a DID document lists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResolvedMethod {
    /// The identifier of the method, an absolute DID URL.
    pub id: String,
    /// Who holds the key.
    pub controller: String,
    /// The type of the method, such as `Multikey`.
    pub method_type: String,
    /// The key, when it is an Ed25519 key.
    pub key: Option<PublicKey>,
    /// The purposes under which the document lists the method.
    pub relationships: BTreeSet<String>,
    /// From when on the key is no longer to be used.
    pub expires: Option<DateTime<Utc>>,
    /// Since when the key is revoked.
    pub revoked: Option<DateTime<Utc>>,
}

/// The document of a DID.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedDid {
    did: Did,
    methods: Vec<ResolvedMethod>,
    document: Value,
}

impl ResolvedDid {
    /// Reads the document of `did`.
    ///
    /// # Errors
    ///
    /// [`DidError::InvalidDocument`] when the text is no JSON object without
    /// repeated members, is the document of another DID, or lists a method
    /// twice, an Ed25519 key that is none, or a private key.
    pub fn from_json(did: &Did, json: &str) -> Result<Self, DidError> {
        let document = legalis_crypto::canonical::parse_strict(json).map_err(invalid)?;
        let members = document
            .as_object()
            .ok_or_else(|| invalid("it is no JSON object"))?;
        let uri = did.to_uri();
        if members.get("id").and_then(Value::as_str) != Some(uri.as_str()) {
            return Err(invalid(format!("it is not that of {uri}")));
        }
        let mut methods = Vec::new();
        for method in list(members, "verificationMethod")? {
            methods.push(read_method(&uri, method)?);
        }
        // The places of the methods inside `verificationMethod`; one that
        // stands in a relationship itself is for that purpose only.
        let shared = methods.len();
        for relationship in RELATIONSHIPS {
            for entry in list(members, relationship)? {
                match entry {
                    Value::String(id) => {
                        let id = absolute(&uri, id);
                        // A method of another document is not known here.
                        if let Some(method) = methods
                            .iter_mut()
                            .take(shared)
                            .find(|method| method.id == id)
                        {
                            method.relationships.insert(relationship.to_string());
                        }
                    }
                    embedded => {
                        let mut method = read_method(&uri, embedded)?;
                        method.relationships.insert(relationship.to_string());
                        methods.push(method);
                    }
                }
            }
            if methods.len() > MAX_METHODS {
                return Err(invalid("it has too many verification methods"));
            }
        }
        let distinct: BTreeSet<_> = methods.iter().map(|method| &method.id).collect();
        if distinct.len() != methods.len() {
            return Err(invalid("two verification methods have the same id"));
        }
        Ok(Self {
            did: did.clone(),
            methods,
            document,
        })
    }

    /// The document that follows from a `did:key` of an Ed25519 key.
    ///
    /// # Errors
    ///
    /// [`DidError::InvalidDid`] when it is none.
    pub fn from_did_key(did: &Did) -> Result<Self, DidError> {
        let bad = |e: LodError| DidError::InvalidDid(e.to_string());
        DidKey::public_key(did).map_err(bad)?;
        let method = DidKey::verification_method(did).map_err(bad)?;
        let uri = did.to_uri();
        let document = json!({
            "@context": ["https://www.w3.org/ns/did/v1", "https://w3id.org/security/multikey/v1"],
            "id": uri,
            "verificationMethod": [{
                "id": method,
                "type": "Multikey",
                "controller": uri,
                "publicKeyMultibase": did.identifier,
            }],
            "authentication": [method],
            "assertionMethod": [method],
            "capabilityInvocation": [method],
            "capabilityDelegation": [method],
        });
        Self::from_json(did, &document.to_string())
    }

    /// The DID.
    #[must_use]
    pub fn did(&self) -> &Did {
        &self.did
    }

    /// The keys, those of unknown types included.
    #[must_use]
    pub fn methods(&self) -> &[ResolvedMethod] {
        &self.methods
    }

    /// The whole document as it was read.
    #[must_use]
    pub fn json(&self) -> &Value {
        &self.document
    }

    /// The document as [`DidDocument`], which has less room: Ed25519 keys,
    /// the names of the authentication methods, and services with a single
    /// type and URL. The rest is in [`Self::json`].
    #[must_use]
    pub fn to_document(&self) -> DidDocument {
        let time = |name: &str| {
            let text = self.document.get(name)?.as_str()?;
            let at = DateTime::parse_from_rfc3339(text).ok()?;
            Some(at.with_timezone(&Utc))
        };
        let services = self
            .document
            .get("service")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|service| {
                let text = |name: &str| service.get(name)?.as_str();
                Some(ServiceEndpoint::new(
                    text("id")?,
                    text("type")?,
                    text("serviceEndpoint")?,
                ))
            })
            .collect();
        DidDocument {
            id: self.did.clone(),
            verification_method: self
                .methods
                .iter()
                .filter_map(|method| {
                    let jwk = json!({
                        "kty": "OKP",
                        "crv": "Ed25519",
                        "x": base64url_encode(method.key.as_ref()?.material()),
                    });
                    Some(VerificationMethod::new(
                        method.id.clone(),
                        "JsonWebKey2020",
                        method.controller.clone(),
                        jwk.to_string(),
                    ))
                })
                .collect(),
            authentication: self
                .methods
                .iter()
                .filter(|method| method.relationships.contains("authentication"))
                .map(|method| method.id.clone())
                .collect(),
            service: services,
            created: time("created"),
            updated: time("updated"),
        }
    }
}

fn list<'a>(members: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], DidError> {
    match members.get(name) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(invalid(format!("{name} is no list"))),
    }
}

/// A DID URL may be written relative to the DID, as `#key-1`.
fn absolute(did: &str, id: &str) -> String {
    if id.starts_with('#') {
        format!("{did}{id}")
    } else {
        id.to_string()
    }
}

fn read_method(did: &str, method: &Value) -> Result<ResolvedMethod, DidError> {
    let members = method
        .as_object()
        .ok_or_else(|| invalid("a verification method is no JSON object"))?;
    let text = |name: &str| {
        members
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(format!("a verification method has no {name}")))
    };
    let time = |name: &str| {
        members
            .get(name)
            .map(|value| {
                value
                    .as_str()
                    .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                    .map(|at| at.with_timezone(&Utc))
                    .ok_or_else(|| invalid(format!("{name}: {value} is no time")))
            })
            .transpose()
    };
    Ok(ResolvedMethod {
        id: absolute(did, text("id")?),
        controller: text("controller")?.to_string(),
        method_type: text("type")?.to_string(),
        key: read_key(members)?,
        relationships: BTreeSet::new(),
        expires: time("expires")?,
        revoked: time("revoked")?,
    })
}

/// The Ed25519 key of a method, `None` when it has another one.
fn read_key(members: &Map<String, Value>) -> Result<Option<PublicKey>, DidError> {
    if ["secretKeyMultibase", "privateKeyMultibase", "secretKeyJwk"]
        .iter()
        .any(|name| members.contains_key(*name))
    {
        return Err(invalid("it contains a private key"));
    }
    let written = [
        "publicKeyMultibase",
        "publicKeyJwk",
        "publicKeyBase58",
        "publicKeyHex",
        "publicKeyPem",
    ];
    if written.iter().filter(|n| members.contains_key(**n)).count() > 1 {
        return Err(invalid("a verification method has two keys"));
    }
    let bytes = if let Some(jwk) = members.get("publicKeyJwk") {
        if jwk.get("d").is_some() {
            return Err(invalid("it contains a private key"));
        }
        if jwk.get("kty") != Some(&json!("OKP")) || jwk.get("crv") != Some(&json!("Ed25519")) {
            return Ok(None);
        }
        let x = jwk.get("x").and_then(Value::as_str).unwrap_or_default();
        base64url_decode(x).map_err(invalid)?
    } else if let Some(text) = members.get("publicKeyMultibase").and_then(Value::as_str) {
        match multiformats::DidKey::from_multikey(text) {
            Ok(key) if key.key_type() == DidKeyType::Ed25519 => key.public_key().to_vec(),
            Ok(_) => return Ok(None),
            Err(error) if error.is_unsupported() => return Ok(None),
            Err(error) => return Err(invalid(error)),
        }
    } else if let Some(text) = members.get("publicKeyBase58").and_then(Value::as_str) {
        if members.get("type") != Some(&json!("Ed25519VerificationKey2018")) {
            return Ok(None);
        }
        base58btc_decode(text).map_err(invalid)?
    } else {
        return Ok(None);
    };
    let bytes = <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| invalid("an Ed25519 key that has not 32 bytes"))?;
    PublicKey::from_ed25519(bytes).map(Some).map_err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const DID: &str = "did:web:justice.example";
    // The key of RFC 8032, section 7.1, test 1.
    const JWK_X: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
    const MULTIKEY: &str = "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

    fn did() -> Did {
        Did::parse(DID).unwrap()
    }

    fn document() -> Value {
        json!({
            "@context": "https://www.w3.org/ns/did/v1",
            "id": DID,
            "created": "2026-01-01T00:00:00Z",
            "verificationMethod": [
                { "id": "#a", "type": "JsonWebKey2020", "controller": DID,
                  "publicKeyJwk": { "kty": "OKP", "crv": "Ed25519", "x": JWK_X } },
                { "id": format!("{DID}#p"), "type": "JsonWebKey2020", "controller": DID,
                  "publicKeyJwk": { "kty": "EC", "crv": "P-256", "x": "AA", "y": "AA" } },
            ],
            "assertionMethod": ["#a", format!("{DID}#p"), "did:web:other.example#x"],
            "authentication": [
                { "id": "#b", "type": "Multikey", "controller": DID,
                  "publicKeyMultibase": MULTIKEY, "expires": "2027-01-01T00:00:00Z" },
            ],
            "service": [
                { "id": "#s", "type": "LinkedDomains", "serviceEndpoint": "https://justice.example/" },
                { "id": "#t", "type": "X", "serviceEndpoint": { "uri": "https://x.example/" } },
            ],
        })
    }

    #[test]
    fn keys_and_their_purposes_are_read() {
        let read = ResolvedDid::from_json(&did(), &document().to_string()).unwrap();
        let [a, p, b] = read.methods() else {
            panic!("{:?}", read.methods())
        };
        assert_eq!(a.id, "did:web:justice.example#a");
        assert_eq!(
            legalis_crypto::encoding::hex_encode(a.key.as_ref().unwrap().material()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(a.relationships, BTreeSet::from(["assertionMethod".into()]));
        assert!(p.key.is_none());
        assert_eq!(b.relationships, BTreeSet::from(["authentication".into()]));
        assert!(b.expires.is_some());
        let short = read.to_document();
        assert_eq!(short.verification_method.len(), 2);
        assert_eq!(short.authentication, ["did:web:justice.example#b"]);
        assert_eq!(short.service.len(), 1);
        assert!(short.created.is_some());
    }

    #[test]
    fn documents_that_cannot_be_trusted_are_refused() {
        type Change = fn(&mut Value);
        let changes: [(&str, Change); 9] = [
            ("another DID", |d| {
                d["id"] = json!("did:web:other.example");
            }),
            ("no id", |d| {
                d.as_object_mut().unwrap().remove("id");
            }),
            ("the same method twice", |d| {
                d["authentication"][0]["id"] = json!("#a")
            }),
            ("a private key", |d| {
                d["verificationMethod"][0]["publicKeyJwk"]["d"] = json!("AA");
            }),
            ("a short key", |d| {
                d["verificationMethod"][0]["publicKeyJwk"]["x"] = json!("AA");
            }),
            ("two keys", |d| {
                d["verificationMethod"][0]["publicKeyMultibase"] = json!(MULTIKEY);
            }),
            ("a damaged multikey", |d| {
                d["authentication"][0]["publicKeyMultibase"] = {
                    let short = legalis_crypto::encoding::base58btc_encode(&[0xed, 1, 7]);
                    json!(format!("z{short}"))
                };
            }),
            ("a time that is none", |d| {
                d["authentication"][0]["revoked"] = json!("yesterday");
            }),
            ("no list", |d| d["authentication"] = json!("#a")),
        ];
        for (what, change) in changes {
            let mut changed = document();
            change(&mut changed);
            let read = ResolvedDid::from_json(&did(), &changed.to_string());
            assert!(matches!(read, Err(DidError::InvalidDocument(_))), "{what}");
        }
        let twice = document().to_string().replacen('{', "{\"id\":\"x\",", 1);
        assert!(ResolvedDid::from_json(&did(), &twice).is_err());
    }

    #[test]
    fn a_did_key_is_its_own_document() {
        let did = Did::new("key", MULTIKEY);
        let read = ResolvedDid::from_did_key(&did).unwrap();
        let method = &read.methods()[0];
        assert_eq!(method.id, format!("did:key:{MULTIKEY}#{MULTIKEY}"));
        assert!(method.key.is_some() && method.relationships.contains("assertionMethod"));
        assert!(ResolvedDid::from_did_key(&self::did()).is_err());
    }

    proptest! {
        #[test]
        fn no_document_makes_the_reader_panic(
            at in any::<prop::sample::Index>(), new in any::<char>(), cut in any::<bool>()
        ) {
            let mut text: Vec<char> = document().to_string().chars().collect();
            let at = at.index(text.len());
            if cut { text.truncate(at) } else { text[at] = new }
            let _ = ResolvedDid::from_json(&did(), &text.into_iter().collect::<String>())
                .map(|read| read.to_document());
        }
    }
}
