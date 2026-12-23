//! Client certificates for mutual TLS.
//!
//! The private key becomes a rustls `SigningKey` of
//! `oxitls-rustcrypto-provider` (the provider this crate's TLS
//! configurations run on), and `rustls-webpki` checks that the leaf
//! certificate names that key. Both are part of the rustls
//! `CryptoProvider` wiring and are the documented exception to
//! legalis-crypto being the home of every primitive (see the crate's
//! README): the TLS state machine calls the key through rustls's own
//! `SigningKey` trait during the handshake.

use std::fmt;
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use zeroize::Zeroize;

use crate::error::NetError;

/// A certificate chain and its private key, presented to servers that ask
/// for a client certificate (mutual TLS).
///
/// The key is parsed once, when the identity is created, into the signing
/// key of the Pure Rust provider (ECDSA P-256 / P-384, Ed25519 or RSA); the
/// encoded key bytes are zeroised as soon as they are parsed, the parsed
/// keys zeroise themselves on drop, and the key never appears in `Debug`
/// output. The private key must belong to the first certificate of the
/// chain, which is checked.
///
/// Cloning is cheap (the identity is shared). Two identities are equal
/// when their certificate chains are equal; since each key is checked
/// against its certificate, equal chains imply equal keys.
///
/// ```
/// # fn run(chain_pem: &[u8], key_pem: &[u8]) -> Result<(), legalis_net::NetError> {
/// use legalis_net::TlsOptions;
/// use legalis_net::tls::ClientIdentity;
///
/// let identity = ClientIdentity::from_pem(chain_pem, key_pem)?;
/// let options = TlsOptions::new().client_identity(identity);
/// # drop(options);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct ClientIdentity {
    certified: Arc<CertifiedKey>,
}

/// Owner of a decoded private key that zeroises it on every path.
struct KeyGuard(PrivateKeyDer<'static>);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

fn identity_error(reason: impl Into<String>) -> NetError {
    NetError::InvalidClientIdentity {
        reason: reason.into(),
    }
}

impl ClientIdentity {
    /// An identity from PEM: `chain_pem` holds the client certificate
    /// followed by any intermediates (`CERTIFICATE` sections), `key_pem`
    /// the private key (`PRIVATE KEY`, `EC PRIVATE KEY` or
    /// `RSA PRIVATE KEY`).
    ///
    /// # Errors
    ///
    /// [`NetError::Pem`] for malformed PEM, [`NetError::NoCertificatesInPem`]
    /// for a chain without certificates, and
    /// [`NetError::InvalidClientIdentity`] when the key is missing, of an
    /// unsupported type, or does not match the certificate.
    pub fn from_pem(chain_pem: &[u8], key_pem: &[u8]) -> Result<Self, NetError> {
        let chain = CertificateDer::pem_slice_iter(chain_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(NetError::Pem)?;
        if chain.is_empty() {
            return Err(NetError::NoCertificatesInPem);
        }
        let key = KeyGuard(PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| match e {
            rustls::pki_types::pem::Error::NoItemsFound => {
                identity_error("the PEM input contains no private key")
            }
            other => NetError::Pem(other),
        })?);
        Self::from_parts(chain, &key.0)
    }

    /// An identity from DER: the client certificate first, then any
    /// intermediates, and the private key (PKCS #8, SEC1 or PKCS #1). The
    /// key is read in place and not copied.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidClientIdentity`] for an empty chain, a key that is
    /// not recognisable DER or of an unsupported type, or a key that does
    /// not match the certificate.
    pub fn from_der(chain: Vec<Vec<u8>>, key_der: &[u8]) -> Result<Self, NetError> {
        if chain.is_empty() {
            return Err(identity_error("the certificate chain is empty"));
        }
        let chain = chain.into_iter().map(CertificateDer::from).collect();
        let key = PrivateKeyDer::try_from(key_der)
            .map_err(|e| identity_error(format!("the private key is not recognised: {e}")))?;
        Self::from_parts(chain, &key)
    }

    fn from_parts(
        chain: Vec<CertificateDer<'static>>,
        key: &PrivateKeyDer<'_>,
    ) -> Result<Self, NetError> {
        let signing_key = oxitls_rustcrypto_provider::sign::any_supported_type(key)
            .map_err(|e| identity_error(format!("unsupported or malformed private key: {e}")))?;
        let certified = CertifiedKey::new(chain, signing_key);
        match certified.keys_match() {
            Ok(()) => {}
            // The provider's keys do not expose their public half; prove
            // possession instead.
            Err(rustls::Error::InconsistentKeys(rustls::InconsistentKeys::Unknown)) => {
                check_possession(&certified)?;
            }
            Err(rustls::Error::InconsistentKeys(rustls::InconsistentKeys::KeyMismatch)) => {
                return Err(mismatch());
            }
            Err(e) => return Err(identity_error(format!("unusable certificate: {e}"))),
        }
        Ok(Self {
            certified: Arc::new(certified),
        })
    }

    /// The certificate chain, client certificate first (DER).
    pub fn certificates(&self) -> impl Iterator<Item = &[u8]> {
        self.certified.cert.iter().map(|cert| cert.as_ref())
    }

    /// Number of certificates in the chain.
    pub fn certificate_count(&self) -> usize {
        self.certified.cert.len()
    }

    pub(crate) fn certified_key(&self) -> Arc<CertifiedKey> {
        Arc::clone(&self.certified)
    }
}

fn mismatch() -> NetError {
    identity_error("the private key does not belong to the first certificate")
}

/// Sign a fixed message with the key and verify the signature with the
/// public key of the first certificate, under every signature scheme the
/// provider can verify. A key that does not belong to the certificate
/// cannot pass.
fn check_possession(certified: &CertifiedKey) -> Result<(), NetError> {
    const MESSAGE: &[u8] = b"legalis-net client identity key check";
    let leaf = certified
        .end_entity_cert()
        .map_err(|e| identity_error(format!("unusable certificate chain: {e}")))?;
    let cert = webpki::EndEntityCert::try_from(leaf)
        .map_err(|e| identity_error(format!("the client certificate is not valid DER: {e}")))?;
    let mapping = oxitls_rustcrypto_provider::provider()
        .signature_verification_algorithms
        .mapping;
    let schemes: Vec<rustls::SignatureScheme> = mapping.iter().map(|(scheme, _)| *scheme).collect();
    let signer = certified
        .key
        .choose_scheme(&schemes)
        .ok_or_else(|| identity_error("the private key supports no usable signature scheme"))?;
    let scheme = signer.scheme();
    let signature = signer
        .sign(MESSAGE)
        .map_err(|e| identity_error(format!("the private key cannot sign: {e}")))?;
    let verified = mapping
        .iter()
        .filter(|(candidate, _)| *candidate == scheme)
        .flat_map(|(_, algorithms)| algorithms.iter())
        .any(|algorithm| {
            cert.verify_signature(*algorithm, MESSAGE, &signature)
                .is_ok()
        });
    if verified { Ok(()) } else { Err(mismatch()) }
}

impl PartialEq for ClientIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.certified, &other.certified)
            || self.certified.cert == other.certified.cert
    }
}

impl Eq for ClientIdentity {}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientIdentity")
            .field("certificates", &self.certified.cert.len())
            .field("key_algorithm", &self.certified.key.algorithm())
            .field("key", &crate::redact::REDACTED)
            .finish()
    }
}
