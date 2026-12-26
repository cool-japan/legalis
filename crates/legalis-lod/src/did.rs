//! Decentralized Identifier (DID) support for legal resources.
//!
//! This module implements DID methods for legal knowledge graphs,
//! enabling decentralized identity and verifiable credentials.

use crate::{LodError, LodResult, RdfValue, Triple};
use legalis_crypto::encoding::base64url_encode;
use legalis_crypto::multiformats::{self, DidKeyType};
use legalis_crypto::sign::{PublicKey, SignatureAlgorithm};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// DID (Decentralized Identifier) representation.
///
/// Format: did:method:identifier
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Did {
    /// DID method (e.g., "key", "web", "ipld")
    pub method: String,
    /// Method-specific identifier
    pub identifier: String,
}

impl Did {
    /// Creates a new DID.
    pub fn new(method: impl Into<String>, identifier: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            identifier: identifier.into(),
        }
    }

    /// Parses a DID (W3C DID Core, section 3.1). A DID URL with a path, query
    /// or fragment is none.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when it does not follow the syntax.
    pub fn parse(did: &str) -> LodResult<Self> {
        let invalid = || LodError::InvalidUri(format!("Invalid DID format: {did}"));
        let (method, identifier) = did
            .strip_prefix("did:")
            .and_then(|rest| rest.split_once(':'))
            .ok_or_else(invalid)?;
        let method_holds = !method.is_empty()
            && method
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if !method_holds || identifier.is_empty() || identifier.ends_with(':') {
            return Err(invalid());
        }
        let mut bytes = identifier.bytes();
        while let Some(byte) = bytes.next() {
            let holds = match byte {
                b'%' => (0..2).all(|_| bytes.next().is_some_and(|b| b.is_ascii_hexdigit())),
                b'.' | b'-' | b'_' | b':' => true,
                _ => byte.is_ascii_alphanumeric(),
            };
            if !holds {
                return Err(invalid());
            }
        }
        Ok(Self::new(method, identifier))
    }

    /// Returns the URI form.
    pub fn to_uri(&self) -> String {
        format!("did:{}:{}", self.method, self.identifier)
    }
}

impl fmt::Display for Did {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "did:{}:{}", self.method, self.identifier)
    }
}

/// DID document containing public keys and service endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DidDocument {
    /// The DID this document describes
    pub id: Did,
    /// Verification methods (public keys)
    pub verification_method: Vec<VerificationMethod>,
    /// Authentication methods
    pub authentication: Vec<String>,
    /// Service endpoints
    pub service: Vec<ServiceEndpoint>,
    /// Creation timestamp
    pub created: Option<chrono::DateTime<chrono::Utc>>,
    /// Last update timestamp
    pub updated: Option<chrono::DateTime<chrono::Utc>>,
}

impl DidDocument {
    /// Creates a new DID document.
    pub fn new(did: Did) -> Self {
        Self {
            id: did,
            verification_method: Vec::new(),
            authentication: Vec::new(),
            service: Vec::new(),
            created: Some(chrono::Utc::now()),
            updated: None,
        }
    }

    /// Adds a verification method.
    pub fn add_verification_method(&mut self, method: VerificationMethod) {
        self.verification_method.push(method);
    }

    /// Adds an authentication method.
    pub fn add_authentication(&mut self, method_id: impl Into<String>) {
        self.authentication.push(method_id.into());
    }

    /// Adds a service endpoint.
    pub fn add_service(&mut self, service: ServiceEndpoint) {
        self.service.push(service);
    }

    /// Updates the timestamp.
    pub fn update(&mut self) {
        self.updated = Some(chrono::Utc::now());
    }

    /// Exports to JSON.
    pub fn to_json(&self) -> LodResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Imports from JSON.
    pub fn from_json(json: &str) -> LodResult<Self> {
        serde_json::from_str(json).map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Converts to RDF triples.
    pub fn to_triples(&self, base_uri: &str) -> Vec<Triple> {
        let mut triples = Vec::new();
        let subject = self.id.to_uri();

        // Type
        triples.push(Triple {
            subject: subject.clone(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("https://w3id.org/did#DIDDocument".to_string()),
        });

        // Verification methods
        for (i, vm) in self.verification_method.iter().enumerate() {
            let vm_uri = format!("{}#key-{}", base_uri, i);
            triples.push(Triple {
                subject: subject.clone(),
                predicate: "https://w3id.org/security#verificationMethod".to_string(),
                object: RdfValue::Uri(vm_uri.clone()),
            });

            triples.push(Triple {
                subject: vm_uri.clone(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("https://w3id.org/security#VerificationMethod".to_string()),
            });

            triples.push(Triple {
                subject: vm_uri.clone(),
                predicate: "https://w3id.org/security#publicKeyJwk".to_string(),
                object: RdfValue::string(&vm.public_key_jwk),
            });
        }

        // Services
        for service in &self.service {
            let id = crate::iri::encode_segment(service.id.trim_start_matches('#'));
            let service_uri = format!("{base_uri}#{id}");
            triples.push(Triple {
                subject: subject.clone(),
                predicate: "https://w3id.org/did#service".to_string(),
                object: RdfValue::Uri(service_uri.clone()),
            });

            triples.push(Triple {
                subject: service_uri.clone(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri(service.service_type.clone()),
            });

            triples.push(Triple {
                subject: service_uri,
                predicate: "https://w3id.org/did#serviceEndpoint".to_string(),
                object: RdfValue::Uri(service.service_endpoint.clone()),
            });
        }

        triples
    }
}

/// Verification method (public key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationMethod {
    /// Method ID
    pub id: String,
    /// Key type (e.g., "Ed25519VerificationKey2020")
    pub key_type: String,
    /// Controller DID
    pub controller: String,
    /// Public key in JWK format
    pub public_key_jwk: String,
}

impl VerificationMethod {
    /// Creates a new verification method.
    pub fn new(
        id: impl Into<String>,
        key_type: impl Into<String>,
        controller: impl Into<String>,
        public_key_jwk: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            key_type: key_type.into(),
            controller: controller.into(),
            public_key_jwk: public_key_jwk.into(),
        }
    }
}

/// Service endpoint for DID communication.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceEndpoint {
    /// Service ID
    pub id: String,
    /// Service type
    pub service_type: String,
    /// Endpoint URL
    pub service_endpoint: String,
}

impl ServiceEndpoint {
    /// Creates a new service endpoint.
    pub fn new(
        id: impl Into<String>,
        service_type: impl Into<String>,
        service_endpoint: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            service_type: service_type.into(),
            service_endpoint: service_endpoint.into(),
        }
    }
}

/// DID resolver for retrieving DID documents.
#[derive(Debug, Default)]
pub struct DidResolver {
    /// Cache of resolved DID documents
    cache: HashMap<String, DidDocument>,
}

impl DidResolver {
    /// Creates a new DID resolver.
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    /// The registered document of a DID. That of a `did:key` follows from the
    /// DID itself and needs no registration. Nothing is fetched: `None` means
    /// that no document was registered, not that there is none. To fetch the
    /// document of a `did:web`, use `did_web::DidWebResolver` (feature
    /// `did-web`).
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] or an unsupported key type for a `did:key`.
    pub fn resolve(&self, did: &Did) -> LodResult<Option<DidDocument>> {
        match self.cache.get(&did.to_string()) {
            None if did.method == "key" => DidKey::document(did).map(Some),
            registered => Ok(registered.cloned()),
        }
    }

    /// Registers a DID document.
    pub fn register(&mut self, doc: DidDocument) {
        self.cache.insert(doc.id.to_string(), doc);
    }

    /// Lists all registered DIDs.
    pub fn list_dids(&self) -> Vec<Did> {
        self.cache.values().map(|doc| doc.id.clone()).collect()
    }

    /// Returns the number of registered DIDs.
    pub fn count(&self) -> usize {
        self.cache.len()
    }
}

/// DID method for identifiers that contain their public key (`did:key`).
pub struct DidKey;

impl DidKey {
    fn parse(did: &Did) -> LodResult<multiformats::DidKey> {
        multiformats::DidKey::parse(&did.to_uri())
            .map_err(|e| LodError::InvalidUri(format!("{did}: {e}")))
    }

    /// The DID of an Ed25519 key.
    ///
    /// # Errors
    ///
    /// An error of [`LodError::is_unsupported`] for other keys: did:key does
    /// not define any for post-quantum keys.
    pub fn from_public_key(key: &PublicKey) -> LodResult<Did> {
        if key.algorithm() != SignatureAlgorithm::Ed25519 {
            return Err(LodError::unsupported(format!(
                "a did:key of a key for {:?}",
                key.algorithm()
            )));
        }
        let key = multiformats::DidKey::new(DidKeyType::Ed25519, key.material())
            .map_err(|e| LodError::InvalidUri(e.to_string()))?;
        Did::parse(&key.to_string())
    }

    /// The DID of an Ed25519 public key (RFC 8032 encoding).
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the bytes are no usable key.
    pub fn from_ed25519(key: &[u8; 32]) -> LodResult<Did> {
        let key = PublicKey::from_ed25519(*key).map_err(|e| LodError::InvalidUri(e.to_string()))?;
        Self::from_public_key(&key)
    }

    /// The key of a DID.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when it is no `did:key`, and an error of
    /// [`LodError::is_unsupported`] when its key is not an Ed25519 key.
    pub fn public_key(did: &Did) -> LodResult<PublicKey> {
        let key = Self::parse(did)?;
        if key.key_type() != DidKeyType::Ed25519 {
            return Err(LodError::unsupported(format!(
                "signatures of a did:key with a key of type {:?}",
                key.key_type()
            )));
        }
        let bytes = <[u8; 32]>::try_from(key.public_key())
            .map_err(|e| LodError::InvalidUri(format!("{did}: {e}")))?;
        PublicKey::from_ed25519(bytes).map_err(|e| LodError::InvalidUri(format!("{did}: {e}")))
    }

    /// The name of the only verification method of a DID.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when it is no `did:key`.
    pub fn verification_method(did: &Did) -> LodResult<String> {
        Ok(format!("{did}#{}", Self::parse(did)?.multikey()))
    }

    /// The document that follows from a DID.
    ///
    /// # Errors
    ///
    /// As [`Self::public_key`].
    pub fn document(did: &Did) -> LodResult<DidDocument> {
        let key = Self::public_key(did)?;
        let method = Self::verification_method(did)?;
        let jwk = serde_json::json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "x": base64url_encode(key.material()),
        });
        Ok(DidDocument {
            id: did.clone(),
            verification_method: vec![VerificationMethod::new(
                method.clone(),
                "JsonWebKey2020",
                did.to_uri(),
                jwk.to_string(),
            )],
            authentication: vec![method],
            service: Vec::new(),
            created: None,
            updated: None,
        })
    }
}

/// DID method for IPLD-based identifiers. (`ipld` is a name of this crate, no
/// registered DID method.)
pub struct DidIpld;

impl DidIpld {
    /// Creates a DID from an IPLD CID, whose text it contains (CIDv1 in
    /// base32). A hash that is no content identifier is taken as it is; the
    /// result then does not give a CID back.
    pub fn from_cid(cid: &crate::ipld::Cid) -> Did {
        match cid.to_multiformats() {
            Ok(cid) => Did::new("ipld", cid.to_string()),
            Err(_) => Did::new("ipld", cid.hash.clone()),
        }
    }

    /// Extracts the CID from a DID. The hexadecimal SHA-256 digests that
    /// releases up to 0.1.6 wrote are read as `dag-json`.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the DID is of another method or has no
    /// CID.
    pub fn to_cid(did: &Did) -> LodResult<crate::ipld::Cid> {
        if did.method != "ipld" {
            return Err(LodError::InvalidUri(format!("Not an IPLD DID: {}", did)));
        }
        let old = crate::ipld::Cid::new(&did.identifier, "dag-json");
        if did.identifier.len() == 64 && old.to_multiformats().is_ok() {
            return Ok(old);
        }
        crate::ipld::Cid::parse(&did.identifier)
    }
}

/// DID method for web-based identifiers.
pub struct DidWeb;

impl DidWeb {
    /// Creates a DID from a web domain, with a port if there is one
    /// (`example.org:8443`).
    pub fn from_domain(domain: &str) -> Did {
        Did::new("web", domain.replace(':', "%3A"))
    }

    /// Extracts the domain from a DID, with the port if there is one.
    pub fn to_domain(did: &Did) -> LodResult<String> {
        if did.method != "web" {
            return Err(LodError::InvalidUri(format!("Not a web DID: {}", did)));
        }
        let host = did.identifier.split(':').next().unwrap_or_default();
        let domain = crate::iri::decode_segment(host)?;
        let (name, port) = match domain.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (domain.as_str(), None),
        };
        let holds = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
        let port_holds = port.is_none_or(|port| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
        });
        if name.is_empty() || !name.bytes().all(holds) || !port_holds {
            return Err(LodError::InvalidUri(format!("{did} has no domain")));
        }
        Ok(domain)
    }

    /// Constructs the URL of the DID document: `/.well-known/did.json` of the
    /// domain, or `did.json` below the path that the DID has.
    pub fn well_known_url(did: &Did) -> LodResult<String> {
        let domain = Self::to_domain(did)?;
        let checked = Did::parse(&did.to_uri())?;
        let path: Vec<&str> = checked.identifier.split(':').skip(1).collect();
        if path.is_empty() {
            return Ok(format!("https://{domain}/.well-known/did.json"));
        }
        // A URL parser reads "%2e%2e" as "..", and a server may read "%2F"
        // as "/": the document of somebody else would be the answer.
        for segment in &path {
            let plain = crate::iri::decode_segment(segment)?;
            let hidden = |c: char| matches!(c, '/' | '\\' | '%') || c.is_control();
            if matches!(plain.as_str(), "" | "." | "..") || plain.contains(hidden) {
                return Err(LodError::InvalidUri(format!("{did} has no clear path")));
            }
        }
        Ok(format!("https://{domain}/{}/did.json", path.join("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_did_creation() {
        let did = Did::new("key", "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
        assert_eq!(did.method, "key");
        assert_eq!(
            did.to_string(),
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"
        );
    }

    #[test]
    fn test_did_parse() {
        let did_str = "did:web:example.org";
        let did = Did::parse(did_str).unwrap();
        assert_eq!(did.method, "web");
        assert_eq!(did.identifier, "example.org");
    }

    #[test]
    fn test_did_parse_invalid() {
        let result = Did::parse("invalid:did:format");
        assert!(result.is_err());
    }

    #[test]
    fn test_did_document() {
        let did = Did::new("web", "example.org");
        let mut doc = DidDocument::new(did.clone());

        let vm = VerificationMethod::new(
            "#key-1",
            "Ed25519VerificationKey2020",
            did.to_string(),
            "{}",
        );
        doc.add_verification_method(vm);

        assert_eq!(doc.verification_method.len(), 1);
    }

    #[test]
    fn test_did_document_json() {
        let did = Did::new("web", "example.org");
        let doc = DidDocument::new(did);

        let json = doc.to_json().unwrap();
        let parsed = DidDocument::from_json(&json).unwrap();

        assert_eq!(doc.id, parsed.id);
    }

    #[test]
    fn test_did_resolver() {
        let mut resolver = DidResolver::new();

        let did = Did::new("web", "example.org");
        let doc = DidDocument::new(did.clone());

        resolver.register(doc);

        let resolved = resolver.resolve(&did).unwrap();
        assert!(resolved.is_some());
        assert_eq!(resolved.unwrap().id, did);
    }

    #[test]
    fn test_did_ipld() {
        let cid = crate::ipld::Cid::from_bytes(b"content", "dag-json");
        let did = DidIpld::from_cid(&cid);

        assert_eq!(did.method, "ipld");
        assert!(did.identifier.starts_with("bagu"), "{did}");
        assert_eq!(DidIpld::to_cid(&did).unwrap(), cid);

        let old = Did::new("ipld", legalis_crypto::hash::sha256(b"content").to_hex());
        let read = DidIpld::to_cid(&old).unwrap();
        assert_eq!(
            read.to_multiformats().unwrap(),
            cid.to_multiformats().unwrap()
        );
        assert!(DidIpld::to_cid(&Did::new("ipld", "QmTest123")).is_err());
    }

    #[test]
    fn a_did_key_contains_its_key() {
        // From the did:key specification.
        let did = Did::parse("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        let key = DidKey::public_key(&did).unwrap();
        assert_eq!(DidKey::from_public_key(&key).unwrap(), did);
        let document = DidResolver::new().resolve(&did).unwrap().unwrap();
        assert_eq!(
            document.authentication[0],
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK#\
             z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"
        );
        assert!(DidResolver::new().resolve(&Did::new("key", "zzz")).is_err());
        let p256 = Did::parse("did:key:zDnaerDaTF5BXEavCrfRZEk316dpbLsfPDZ3WJ5hRTPFU2169").unwrap();
        assert!(DidKey::public_key(&p256).unwrap_err().is_unsupported());
    }

    proptest::proptest! {
        #[test]
        fn no_text_makes_a_did_panic(at in 0usize..80, new in proptest::char::any(), text in ".{0,60}") {
            for good in [
                "did:web:example.org%3A8443:user:alice",
                "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
                "did:ipld:bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e",
            ] {
                let changed: String = good.chars().enumerate().map(|(i, c)| if i == at { new } else { c }).collect();
                for text in [changed, format!("did:web:{text}")] {
                    if let Ok(did) = Did::parse(&text) {
                        proptest::prop_assert_eq!(did.to_uri(), text.as_str());
                        if let Ok(url) = DidWeb::well_known_url(&did) {
                            proptest::prop_assert!(crate::iri::checked_iri(&url).is_ok(), "{}", url);
                        }
                    }
                    let raw = Did::new("web", text.clone());
                    let _ = (DidWeb::well_known_url(&raw), DidIpld::to_cid(&Did::new("ipld", text.clone())));
                    let _ = DidResolver::new().resolve(&Did::new("key", text));
                }
            }
        }
    }

    #[test]
    fn did_syntax_is_checked() {
        for good in ["did:web:example.org%3A8443:user", "did:a1:x_-."] {
            assert_eq!(Did::parse(good).unwrap().to_uri(), good);
        }
        for bad in [
            "did:web:",
            "did::x",
            "did:Web:x",
            "did:web:a/b",
            "did:web:a#k",
            "did:web:a?q",
            "did:web:%3",
            "did:web:a b",
            "did:web:a:",
            "web:x:y",
            "did:web",
        ] {
            assert!(Did::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_url_of_a_web_did_has_its_port_and_path() {
        let url = |did: &str| DidWeb::well_known_url(&Did::parse(did).unwrap());
        assert_eq!(
            url("did:web:example.org%3A8443:user:alice").unwrap(),
            "https://example.org:8443/user/alice/did.json"
        );
        assert_eq!(
            DidWeb::to_domain(&DidWeb::from_domain("example.org:8443")).unwrap(),
            "example.org:8443"
        );
        assert!(url("did:web:evil%2Fx").is_err());
        for path in [
            "..:x", "%2e%2E:x", "%2e:x", "a%2Fb", "a%5Cb", "a%00", "%252e",
        ] {
            assert!(
                url(&format!("did:web:example.org:{path}")).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn test_did_web() {
        let did = DidWeb::from_domain("example.org");

        assert_eq!(did.method, "web");
        assert_eq!(did.identifier, "example.org");

        let url = DidWeb::well_known_url(&did).unwrap();
        assert_eq!(url, "https://example.org/.well-known/did.json");
    }

    #[test]
    fn test_service_endpoint() {
        let service =
            ServiceEndpoint::new("legal-api", "LegalDataAPI", "https://example.org/api/legal");

        assert_eq!(service.id, "legal-api");
        assert_eq!(service.service_type, "LegalDataAPI");
    }

    #[test]
    fn test_did_document_update() {
        let did = Did::new("web", "example.org");
        let mut doc = DidDocument::new(did);

        assert!(doc.updated.is_none());
        doc.update();
        assert!(doc.updated.is_some());
    }

    #[test]
    fn test_did_to_triples() {
        let did = Did::new("web", "example.org");
        let mut doc = DidDocument::new(did.clone());

        let vm = VerificationMethod::new(
            "#key-1",
            "Ed25519VerificationKey2020",
            did.to_string(),
            "{}",
        );
        doc.add_verification_method(vm);

        let triples = doc.to_triples("https://example.org");
        assert!(!triples.is_empty());

        // Check for DID document type
        assert!(triples.iter().any(|t| t.predicate == "rdf:type"));
    }

    #[test]
    fn test_resolver_list_dids() {
        let mut resolver = DidResolver::new();

        let did1 = Did::new("web", "example1.org");
        let did2 = Did::new("web", "example2.org");

        resolver.register(DidDocument::new(did1));
        resolver.register(DidDocument::new(did2));

        let dids = resolver.list_dids();
        assert_eq!(dids.len(), 2);
    }

    #[test]
    fn test_resolver_count() {
        let mut resolver = DidResolver::new();
        assert_eq!(resolver.count(), 0);

        let did = Did::new("web", "example.org");
        resolver.register(DidDocument::new(did));
        assert_eq!(resolver.count(), 1);
    }
}
