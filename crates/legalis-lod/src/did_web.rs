//! Resolving `did:web` identifiers over HTTPS (feature `did-web`).
//!
//! The document of `did:web:example.org` is the file
//! `https://example.org/.well-known/did.json`, that of
//! `did:web:example.org:user:alice` is `https://example.org/user/alice/did.json`
//! (*did:web Method Specification*). What a document says is therefore as
//! trustworthy as the certificate of the host and whoever can write to it;
//! there is no history and no signature.
//!
//! A DID usually comes from a document that somebody else wrote, and
//! resolving it sends a request to the host it names. So the resolver asks
//! only the hosts you list. [`DidWebResolver::for_any_host`] asks every host
//! with a name, which may be one of your own network.

use crate::did::{Did, DidWeb};
use crate::did_document::{DidError, ResolvedDid};
use crate::{LodError, LodResult};
use legalis_net::NetError;
use legalis_net::http::{HttpClient, Request};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Most bytes of a DID document.
const MAX_DOCUMENT_BYTES: u64 = 1 << 20;
/// Most documents that are kept.
const MAX_KEPT: usize = 1024;

/// Fetches the documents of `did:web` identifiers.
#[derive(Debug)]
pub struct DidWebResolver {
    http: HttpClient,
    /// In lower case, with the port if there is one; `None` for all.
    hosts: Option<BTreeSet<String>>,
    lifetime: Duration,
    kept: Mutex<HashMap<String, (Instant, ResolvedDid)>>,
}

impl DidWebResolver {
    fn with(http: &HttpClient, hosts: Option<BTreeSet<String>>) -> LodResult<Self> {
        Ok(Self {
            http: http
                .without_redirects()
                .map_err(|e| LodError::SerializationError(e.to_string()))?,
            hosts,
            lifetime: Duration::ZERO,
            kept: Mutex::default(),
        })
    }

    /// A resolver that asks only these hosts, each written as in a URL
    /// (`example.org` or `example.org:8443`). Redirects are not followed.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the HTTP client cannot be made.
    pub fn new<'a>(http: &HttpClient, hosts: impl IntoIterator<Item = &'a str>) -> LodResult<Self> {
        let hosts = hosts.into_iter().map(str::to_ascii_lowercase).collect();
        Self::with(http, Some(hosts))
    }

    /// A resolver that asks whichever host a DID names. Use it only where a
    /// request to any host, those of your own network included, does no
    /// harm.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn for_any_host(http: &HttpClient) -> LodResult<Self> {
        Self::with(http, None)
    }

    /// Keeps documents for this long. A key that is withdrawn stays usable
    /// until then. Without this call every document is fetched anew.
    #[must_use]
    pub fn keep_for(mut self, lifetime: Duration) -> Self {
        self.lifetime = lifetime;
        self
    }

    fn kept(&self) -> MutexGuard<'_, HashMap<String, (Instant, ResolvedDid)>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn url(&self, did: &Did) -> Result<String, DidError> {
        let invalid = |e: LodError| DidError::InvalidDid(e.to_string());
        let host = DidWeb::to_domain(did)
            .map_err(invalid)?
            .to_ascii_lowercase();
        let name = host.split(':').next().unwrap_or_default();
        // URL parsers read a name whose last label is a number as an IPv4
        // address, in several spellings; the method allows only names.
        let last = name.trim_end_matches('.').rsplit('.').next();
        if last.is_none_or(|label| {
            label.is_empty() || label.bytes().all(|b| b.is_ascii_digit()) || label.starts_with("0x")
        }) {
            return Err(DidError::HostNotAllowed(host));
        }
        if self
            .hosts
            .as_ref()
            .is_some_and(|hosts| !hosts.contains(&host))
        {
            return Err(DidError::HostNotAllowed(host));
        }
        DidWeb::well_known_url(did).map_err(invalid)
    }

    /// The document of a `did:web`, or of a `did:key`, for which nothing is
    /// fetched.
    ///
    /// # Errors
    ///
    /// The [`DidError`] that names the reason; [`DidError::NotFound`] when
    /// the host answers 404 or 410.
    pub async fn resolve(&self, did: &Did) -> Result<ResolvedDid, DidError> {
        match did.method.as_str() {
            "key" => return ResolvedDid::from_did_key(did),
            "web" => {}
            other => return Err(DidError::MethodNotSupported(other.to_string())),
        }
        let url = self.url(did)?;
        let uri = did.to_uri();
        let now = self.http.clock().now();
        if let Some((fetched, document)) = self.kept().get(&uri)
            && now.saturating_duration_since(*fetched) < self.lifetime
        {
            return Ok(document.clone());
        }
        let failed = |error: NetError| match error.status() {
            Some(404 | 410) => DidError::NotFound(uri.clone()),
            _ => DidError::Failed(error.to_string()),
        };
        let request = Request::get(&url)
            .and_then(|r| {
                r.header(
                    "accept",
                    "application/did+ld+json, application/did+json, application/json",
                )
            })
            .map_err(failed)?
            .max_response_bytes(MAX_DOCUMENT_BYTES);
        let response = self.http.send(request).await.map_err(failed)?;
        let text = response
            .text()
            .map_err(|e| DidError::InvalidDocument(e.to_string()))?;
        let document = ResolvedDid::from_json(did, &text)?;
        if !self.lifetime.is_zero() {
            let mut kept = self.kept();
            kept.retain(|_, (fetched, _)| now.saturating_duration_since(*fetched) < self.lifetime);
            if kept.len() < MAX_KEPT {
                kept.insert(uri, (now, document.clone()));
            }
        }
        Ok(document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential_proof::{CredentialTrust, ProofError};
    use crate::data_integrity::{ContextSet, DocumentVerifier, ProofOptions, add_proof};
    use chrono::{TimeZone, Utc};
    use legalis_crypto::encoding::base64url_encode;
    use legalis_crypto::external::RawEd25519Signer;
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse};
    use serde_json::{Value, json};
    use std::sync::Arc;

    struct Host {
        server: MockHttpServer,
        clock: Arc<ManualClock>,
        http: HttpClient,
        name: String,
    }

    fn host() -> Host {
        let server = MockHttpServer::start_tls().unwrap();
        let clock = Arc::new(ManualClock::new());
        let http = HttpClient::builder(server.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .clock(clock.clone())
            .build()
            .unwrap();
        let name = format!("localhost:{}", server.addr().port());
        Host {
            server,
            clock,
            http,
            name,
        }
    }

    impl Host {
        fn did(&self) -> Did {
            DidWeb::from_domain(&self.name)
        }

        fn resolver(&self) -> DidWebResolver {
            DidWebResolver::new(&self.http, [self.name.as_str()]).unwrap()
        }

        fn serve(&self, path: &str, document: &Value) {
            self.server
                .on("GET", path)
                .respond(MockResponse::json(200, document));
        }
    }

    fn document(did: &Did, signer: &RawEd25519Signer) -> Value {
        let did = did.to_uri();
        json!({
            "id": did,
            "verificationMethod": [{
                "id": "#key-1", "type": "JsonWebKey2020", "controller": did,
                "publicKeyJwk": {
                    "kty": "OKP", "crv": "Ed25519", "x": base64url_encode(&signer.public_key()),
                },
            }],
            "assertionMethod": ["#key-1"],
        })
    }

    #[tokio::test]
    async fn a_credential_is_checked_with_the_fetched_key() {
        let host = host();
        let did = host.did();
        let signer = RawEd25519Signer::from_seed(&[1; 32]);
        host.serve("/.well-known/did.json", &document(&did, &signer));
        let resolved = host.resolver().resolve(&did).await.unwrap();
        let mut trust = CredentialTrust::new();
        let methods = trust.authorize_document(&resolved).unwrap();
        assert_eq!(methods, [format!("{did}#key-1")]);
        assert!(
            trust.authorize_document(&resolved).is_err(),
            "known already"
        );

        let at = Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap();
        let contexts = ContextSet::standard();
        let credential = json!({
            "@context": ["https://www.w3.org/ns/credentials/v2"],
            "type": "VerifiableCredential",
            "issuer": did.to_uri(),
            "credentialSubject": { "id": "urn:statute:1" },
        });
        let options = ProofOptions::assertion(&methods[0]).created(at);
        let signed = add_proof(&credential, &options, &contexts, &signer).unwrap();
        let verifier = DocumentVerifier::new(&trust, &contexts);
        assert!(verifier.verify_credential(&signed, at).is_ok());

        // The key is not listed for authentication.
        let request =
            crate::credential_proof::PresentationRequest::with_challenge("c", "d").unwrap();
        let presentation = json!({
            "@context": ["https://www.w3.org/ns/credentials/v2"],
            "type": "VerifiablePresentation",
            "holder": did.to_uri(),
            "verifiableCredential": [signed],
        });
        let options = ProofOptions::authentication(&methods[0], "c", "d").created(at);
        let shown = add_proof(&presentation, &options, &contexts, &signer).unwrap();
        assert!(matches!(
            verifier.verify_presentation(&shown, &request, at),
            Err(ProofError::UntrustedMethod { .. })
        ));
    }

    #[tokio::test]
    async fn a_path_names_another_document() {
        let host = host();
        let did = Did::new("web", format!("{}:user:alice", host.did().identifier));
        let signer = RawEd25519Signer::from_seed(&[2; 32]);
        host.serve("/user/alice/did.json", &document(&did, &signer));
        let resolver = host.resolver();
        assert_eq!(resolver.resolve(&did).await.unwrap().did(), &did);
        assert_eq!(
            resolver.resolve(&host.did()).await,
            Err(DidError::NotFound(host.did().to_uri()))
        );
    }

    #[tokio::test]
    async fn answers_that_are_not_the_document_are_refused() {
        let host = host();
        let did = host.did();
        let other = document(
            &Did::new("web", "other.example"),
            &RawEd25519Signer::from_seed(&[1; 32]),
        );
        let route = "/.well-known/did.json";
        host.server.on("GET", route).respond_sequence([
            MockResponse::json(200, &other),
            MockResponse::text(200, "<html>"),
            MockResponse::text(200, " ".repeat(2 << 20)),
            MockResponse::new(302).header("location", "https://localhost/x"),
            MockResponse::text(500, "no"),
        ]);
        let resolver = host.resolver();
        for expected in ["document", "document", "fetched", "fetched", "fetched"] {
            let error = resolver.resolve(&did).await.unwrap_err();
            let found = match &error {
                DidError::InvalidDocument(_) => "document",
                DidError::Failed(_) => "fetched",
                _ => "other",
            };
            assert_eq!(found, expected, "{error}");
        }
        assert_eq!(host.server.request_count(), 5);
    }

    #[tokio::test]
    async fn only_listed_hosts_with_a_name_are_asked() {
        let host = host();
        let resolver = host.resolver();
        let other = Did::new("web", "other.example");
        assert!(matches!(
            resolver.resolve(&other).await,
            Err(DidError::HostNotAllowed(_))
        ));
        let any = DidWebResolver::for_any_host(&host.http).unwrap();
        let port = host.server.addr().port();
        for address in [
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f000001",
            "127.0.0.0x1",
            "127.0.0.1.",
        ] {
            let did = Did::new("web", format!("{address}%3A{port}"));
            assert!(
                matches!(any.resolve(&did).await, Err(DidError::HostNotAllowed(_))),
                "{address}"
            );
        }
        assert!(matches!(
            any.resolve(&Did::new("ion", "x")).await,
            Err(DidError::MethodNotSupported(_))
        ));
        assert_eq!(host.server.request_count(), 0);
        let key = Did::new("key", "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
        assert!(any.resolve(&key).await.is_ok());
    }

    #[tokio::test]
    async fn documents_are_kept_for_the_time_given() {
        let host = host();
        let did = host.did();
        host.serve(
            "/.well-known/did.json",
            &document(&did, &RawEd25519Signer::from_seed(&[1; 32])),
        );
        let resolver = host.resolver().keep_for(Duration::from_secs(60));
        resolver.resolve(&did).await.unwrap();
        resolver.resolve(&did).await.unwrap();
        assert_eq!(host.server.request_count(), 1);
        host.clock.advance(Duration::from_secs(61));
        resolver.resolve(&did).await.unwrap();
        assert_eq!(host.server.request_count(), 2);
    }
}
