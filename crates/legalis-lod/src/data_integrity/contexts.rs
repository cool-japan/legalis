//! The JSON-LD contexts a signed document may name.
//!
//! The three contexts of the W3C are copies of the published documents
//! (Copyright World Wide Web Consortium, W3C Software and Document License);
//! the tests compare them with the SHA-256 digests that the
//! recommendations give.

use crate::credential_proof::{ProofError, malformed};
use serde_json::Value;
use std::collections::BTreeMap;

/// The context of the Verifiable Credentials Data Model 1.1.
pub const CREDENTIALS_V1: &str = "https://www.w3.org/2018/credentials/v1";
/// The context of the Verifiable Credentials Data Model 2.0.
pub const CREDENTIALS_V2: &str = "https://www.w3.org/ns/credentials/v2";
/// The terms of a Data Integrity proof, for documents with
/// [`CREDENTIALS_V1`]; [`CREDENTIALS_V2`] contains them.
pub const DATA_INTEGRITY_V2: &str = "https://w3id.org/security/data-integrity/v2";
/// The context that [`VerifiableCredential::new`] names: every term that the
/// others do not define is one of the legalis vocabulary. Another verifier
/// needs a copy of this document, see [`ContextSet::document`].
///
/// [`VerifiableCredential::new`]: crate::verifiable::VerifiableCredential::new
pub const LEGALIS_CREDENTIALS_V1: &str = "https://legalis.dev/credentials/v1";

const STANDARD: [(&str, &str); 4] = [
    (
        CREDENTIALS_V1,
        include_str!("contexts/credentials-v1.jsonld"),
    ),
    (
        CREDENTIALS_V2,
        include_str!("contexts/credentials-v2.jsonld"),
    ),
    (
        DATA_INTEGRITY_V2,
        include_str!("contexts/data-integrity-v2.jsonld"),
    ),
    (
        LEGALIS_CREDENTIALS_V1,
        include_str!("contexts/legalis-credentials-v1.jsonld"),
    ),
];

/// The contexts that are known, by URL. A document that names another one is
/// refused; nothing is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSet {
    documents: BTreeMap<String, String>,
}

impl Default for ContextSet {
    fn default() -> Self {
        Self::standard()
    }
}

impl ContextSet {
    /// The contexts whose URLs are constants of this module.
    #[must_use]
    pub fn standard() -> Self {
        Self {
            documents: STANDARD
                .iter()
                .map(|(url, text)| ((*url).to_string(), (*text).to_string()))
                .collect(),
        }
    }

    /// Adds a context you have reviewed: whoever writes a context decides
    /// what the documents that name it mean.
    ///
    /// # Errors
    ///
    /// [`ProofError::Malformed`] when the text is no JSON object with an
    /// `@context`, when the URL is known already, and when the context maps
    /// a term to nothing or to `@index`, `@direction`, `@nest`, `@included`
    /// or `@none`, or resets the context: members would then be dropped
    /// before signing.
    pub fn with_context(mut self, url: &str, document: &str) -> Result<Self, ProofError> {
        let value = legalis_crypto::canonical::parse_strict(document).map_err(malformed)?;
        let context = value
            .get("@context")
            .filter(|context| !context.is_null())
            .ok_or_else(|| malformed(format!("{url} has no @context")))?;
        check_definitions(context)?;
        if self.documents.contains_key(url) {
            return Err(malformed(format!("the context {url} is known already")));
        }
        self.documents.insert(url.to_string(), document.to_string());
        Ok(self)
    }

    /// The text of a context.
    #[must_use]
    pub fn document(&self, url: &str) -> Option<&str> {
        self.documents.get(url).map(String::as_str)
    }
}

/// Refuses definitions that make expansion drop what a document says.
fn check_definitions(context: &Value) -> Result<(), ProofError> {
    let mut open = vec![context];
    while let Some(value) = open.pop() {
        match value {
            Value::Null => return Err(malformed("a context that maps a term to nothing")),
            Value::String(text)
                if matches!(
                    text.as_str(),
                    "@index" | "@direction" | "@nest" | "@included" | "@none"
                ) =>
            {
                return Err(malformed(format!("a context that uses {text}")));
            }
            Value::Array(items) => open.extend(items),
            Value::Object(members) => {
                if members.contains_key("@direction") || members.contains_key("@base") {
                    return Err(malformed("a context that sets @direction or @base"));
                }
                open.extend(members.values());
            }
            _ => {}
        }
    }
    Ok(())
}
