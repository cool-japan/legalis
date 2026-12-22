//! Encrypted assertions (XML Encryption 1.1 as SAML uses it): the content
//! key travels encrypted with RSA-OAEP (SHA-256, MGF1-SHA-256, no label)
//! to the service provider's key, the assertion is encrypted with AES-GCM
//! (128 or 256 bits; 12-byte IV prefix, 16-byte tag suffix).
//!
//! Refused as [`SamlError::Unsupported`]: AES-CBC content encryption
//! (without authentication its padding and parsing errors are a decryption
//! oracle, Jager and Somorovsky 2011), `rsa-oaep-mgf1p` and other key
//! transports with SHA-1, RSA PKCS #1 v1.5 key transport (Bleichenbacher),
//! OAEP labels, `CipherReference`, AES-192. Every failure after the key
//! transport starts is the single [`SamlError::DecryptionFailed`].

use std::fmt;

use oxicrypto_core::Aead as _;
use zeroize::Zeroizing;

use crate::NetError;
use crate::saml::codec::decode_base64;
#[cfg(feature = "test-util")]
use crate::saml::codec::encode_base64;
use crate::saml::error::{SamlError, truncate};
use crate::saml::xml::XmlLimits;
use crate::saml::xml::names::{DSIG_NS, SAML_NS, XENC_NS, XENC11_NS};
use crate::saml::xml::parse::parse;
use crate::saml::xml::tree::{Document, Element, NodeId};
use crate::x509::Certificate;

const AES128_GCM: &str = "http://www.w3.org/2009/xmlenc11#aes128-gcm";
const AES256_GCM: &str = "http://www.w3.org/2009/xmlenc11#aes256-gcm";
const RSA_OAEP_11: &str = "http://www.w3.org/2009/xmlenc11#rsa-oaep";
const MGF1_SHA256: &str = "http://www.w3.org/2009/xmlenc11#mgf1sha256";
const SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
const TYPE_ELEMENT: &str = "http://www.w3.org/2001/04/xmlenc#Element";
const IV_LEN: usize = 12;
const TAG_LEN: usize = 16;
/// Most `EncryptedKey` elements tried.
const MAX_ENCRYPTED_KEYS: usize = 4;

/// The service provider's private key for encrypted assertions: it
/// decrypts RSA-OAEP key transport (SHA-256, MGF1-SHA-256, empty label).
///
/// Implement it over a key store or a hardware module (for example
/// `legalis_crypto::keystore::KeyBackend::rsa_oaep_unwrap`);
/// [`RsaOaepDecryptionKey`] holds the key in memory.
pub trait DecryptionKey: Send + Sync + fmt::Debug {
    /// The certificate of the key (published in service-provider metadata).
    fn certificate(&self) -> &Certificate;

    /// Decrypt an RSA-OAEP (SHA-256, MGF1-SHA-256, empty label) key
    /// transport ciphertext. Every failure must be one indistinguishable
    /// error.
    ///
    /// # Errors
    ///
    /// Any error; the caller reports [`SamlError::DecryptionFailed`].
    fn unwrap_key(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, NetError>;
}

/// An in-memory RSA private key for [`DecryptionKey`] (2048 bits or more;
/// RSA-OAEP from `legalis-crypto`, blinded). The key is zeroized on drop
/// and never printed.
pub struct RsaOaepDecryptionKey {
    key: legalis_crypto::classical::ClassicalPrivateKey,
    certificate: Certificate,
}

impl fmt::Debug for RsaOaepDecryptionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RsaOaepDecryptionKey")
            .field("certificate", &self.certificate.subject().to_string())
            .finish_non_exhaustive()
    }
}

impl RsaOaepDecryptionKey {
    /// Load an RSA PKCS #8 key (DER) that belongs to `certificate`.
    ///
    /// # Errors
    ///
    /// [`SamlError::Unsupported`] for a key that is not RSA or does not
    /// belong to the certificate.
    pub fn from_pkcs8_der(der: &[u8], certificate: Certificate) -> Result<Self, NetError> {
        let key =
            legalis_crypto::classical::ClassicalPrivateKey::from_pkcs8_der(der).map_err(|_| {
                SamlError::unsupported("a private key that is not a usable RSA PKCS #8 key")
            })?;
        if key.public_key().to_spki_der() != certificate.public_key().as_der() {
            return Err(SamlError::unsupported(
                "a private key that does not belong to the certificate",
            )
            .into());
        }
        if key.key_type() != legalis_crypto::classical::ClassicalKeyType::Rsa {
            return Err(SamlError::unsupported("key transport with a key that is not RSA").into());
        }
        Ok(Self { key, certificate })
    }

    /// Load an RSA PKCS #8 key (PEM, `PRIVATE KEY`) that belongs to
    /// `certificate`.
    ///
    /// # Errors
    ///
    /// As [`RsaOaepDecryptionKey::from_pkcs8_der`].
    pub fn from_pkcs8_pem(pem: &str, certificate: Certificate) -> Result<Self, NetError> {
        let key =
            legalis_crypto::classical::ClassicalPrivateKey::from_pkcs8_pem(pem).map_err(|_| {
                SamlError::unsupported("a private key that is not a usable RSA PKCS #8 key")
            })?;
        let der = key
            .to_pkcs8_der()
            .map_err(|_| SamlError::unsupported("an unusable RSA key"))?;
        Self::from_pkcs8_der(der.expose(), certificate)
    }
}

impl DecryptionKey for RsaOaepDecryptionKey {
    fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    fn unwrap_key(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, NetError> {
        self.key
            .rsa_oaep_decrypt(ciphertext)
            .map(|secret| Zeroizing::new(secret.expose().to_vec()))
            .map_err(|_| SamlError::DecryptionFailed.into())
    }
}

fn xenc_child<'d>(
    document: &'d Document,
    id: NodeId,
    namespace: &'d str,
    local: &'d str,
) -> impl Iterator<Item = (NodeId, &'d Element)> + 'd {
    document
        .child_elements(id)
        .filter(move |(_, element)| element.is(namespace, local))
}

fn single<'d>(
    mut iter: impl Iterator<Item = (NodeId, &'d Element)>,
    what: &str,
) -> Result<(NodeId, &'d Element), SamlError> {
    let first = iter
        .next()
        .ok_or_else(|| SamlError::structure(format!("{what} missing")))?;
    if iter.next().is_some() {
        return Err(SamlError::structure(format!("{what} given twice")));
    }
    Ok(first)
}

fn cipher_value(document: &Document, owner: NodeId, limit: usize) -> Result<Vec<u8>, SamlError> {
    let (data, _) = single(
        xenc_child(document, owner, XENC_NS, "CipherData"),
        "CipherData",
    )?;
    if xenc_child(document, data, XENC_NS, "CipherReference")
        .next()
        .is_some()
    {
        return Err(SamlError::unsupported("CipherReference"));
    }
    let (value, _) = single(
        xenc_child(document, data, XENC_NS, "CipherValue"),
        "CipherValue",
    )?;
    let text = document
        .simple_text(value)
        .ok_or_else(|| SamlError::structure("CipherValue with markup"))?;
    decode_base64(&text, "CipherValue", limit)
}

/// Check an `EncryptedKey`'s method: RSA-OAEP with SHA-256 and MGF1-SHA-256.
fn check_key_transport(document: &Document, encrypted_key: NodeId) -> Result<(), SamlError> {
    let (method_id, method) = single(
        xenc_child(document, encrypted_key, XENC_NS, "EncryptionMethod"),
        "EncryptionMethod",
    )?;
    let algorithm = method.attribute("Algorithm").unwrap_or_default();
    if algorithm != RSA_OAEP_11 {
        return Err(SamlError::unsupported(format!(
            "key transport {} (only xmlenc11#rsa-oaep with SHA-256 and MGF1-SHA-256)",
            truncate(algorithm)
        )));
    }
    let mut digest = None;
    let mut mgf = None;
    for (_, parameter) in document.child_elements(method_id) {
        if parameter.is(DSIG_NS, "DigestMethod") && digest.is_none() {
            digest = parameter.attribute("Algorithm");
        } else if parameter.is(XENC11_NS, "MGF") && mgf.is_none() {
            mgf = parameter.attribute("Algorithm");
        } else {
            return Err(SamlError::unsupported(
                "RSA-OAEP parameters other than DigestMethod and MGF (labels)",
            ));
        }
    }
    if digest != Some(SHA256) || mgf != Some(MGF1_SHA256) {
        return Err(SamlError::unsupported(
            "RSA-OAEP with a digest or mask generation function other than SHA-256",
        ));
    }
    Ok(())
}

/// Decrypt the `EncryptedAssertion` at `encrypted` and parse the assertion
/// in the namespace context of the `EncryptedAssertion`.
pub(crate) fn decrypt_assertion(
    document: &Document,
    encrypted: NodeId,
    key: &dyn DecryptionKey,
    limits: &XmlLimits,
) -> Result<Document, SamlError> {
    let (data_id, data) = single(
        xenc_child(document, encrypted, XENC_NS, "EncryptedData"),
        "EncryptedData",
    )?;
    if let Some(kind) = data.attribute("Type")
        && kind != TYPE_ELEMENT
    {
        return Err(SamlError::unsupported(
            "EncryptedData that is not an element",
        ));
    }
    let (_, method) = single(
        xenc_child(document, data_id, XENC_NS, "EncryptionMethod"),
        "EncryptionMethod",
    )?;
    let key_len = match method.attribute("Algorithm").unwrap_or_default() {
        AES128_GCM => 16,
        AES256_GCM => 32,
        other => {
            return Err(SamlError::unsupported(format!(
                "content encryption {} (only AES-128-GCM and AES-256-GCM)",
                truncate(other)
            )));
        }
    };
    let mut encrypted_keys: Vec<NodeId> = Vec::new();
    for (info, _) in xenc_child(document, data_id, DSIG_NS, "KeyInfo") {
        encrypted_keys
            .extend(xenc_child(document, info, XENC_NS, "EncryptedKey").map(|(id, _)| id));
    }
    encrypted_keys
        .extend(xenc_child(document, encrypted, XENC_NS, "EncryptedKey").map(|(id, _)| id));
    if encrypted_keys.is_empty() {
        return Err(SamlError::structure("no EncryptedKey"));
    }
    if encrypted_keys.len() > MAX_ENCRYPTED_KEYS {
        return Err(SamlError::limit(
            "EncryptedKey elements",
            MAX_ENCRYPTED_KEYS,
        ));
    }
    let mut wrapped = Vec::new();
    for &encrypted_key in &encrypted_keys {
        check_key_transport(document, encrypted_key)?;
        wrapped.push(cipher_value(document, encrypted_key, 8 * 1024)?);
    }
    let ciphertext = cipher_value(document, data_id, limits.max_bytes.saturating_mul(2))?;

    // From here on every failure is the same error.
    let content_key = wrapped
        .iter()
        .find_map(|value| key.unwrap_key(value).ok().filter(|k| k.len() == key_len))
        .ok_or(SamlError::DecryptionFailed)?;
    if ciphertext.len() < IV_LEN + TAG_LEN {
        return Err(SamlError::DecryptionFailed);
    }
    let (iv, sealed) = ciphertext.split_at(IV_LEN);
    let mut plaintext = Zeroizing::new(vec![0u8; sealed.len() - TAG_LEN]);
    let opened = if key_len == 16 {
        oxicrypto_aead::Aes128Gcm.open(&content_key, iv, &[], sealed, &mut plaintext)
    } else {
        oxicrypto_aead::Aes256Gcm.open(&content_key, iv, &[], sealed, &mut plaintext)
    };
    let length = opened.map_err(|_| SamlError::DecryptionFailed)?;
    let text = std::str::from_utf8(plaintext.get(..length).ok_or(SamlError::DecryptionFailed)?)
        .map_err(|_| SamlError::DecryptionFailed)?;
    let context = document.in_scope(encrypted);
    let assertion = parse(text, limits, &context).map_err(|_| SamlError::DecryptionFailed)?;
    if !assertion
        .root_element()
        .is_some_and(|root| root.is(SAML_NS, "Assertion"))
    {
        return Err(SamlError::structure(
            "the encrypted content is not an Assertion",
        ));
    }
    Ok(assertion)
}

/// Encrypt `assertion_xml` for `recipient` as an `EncryptedAssertion`
/// (AES-256-GCM content, RSA-OAEP-SHA-256 key transport). Used by the mock
/// identity provider.
#[cfg(feature = "test-util")]
pub(crate) fn encrypt_assertion(
    assertion_xml: &str,
    recipient: &Certificate,
) -> Result<String, NetError> {
    let public = legalis_crypto::classical::ClassicalPublicKey::from_spki_der(
        recipient.public_key().as_der(),
    )
    .map_err(|e| NetError::Crypto {
        reason: format!("recipient key: {e}"),
    })?;
    let content_key =
        Zeroizing::new(
            oxicrypto_rand::random_bytes(32).map_err(|e| NetError::Crypto {
                reason: format!("random: {e}"),
            })?,
        );
    let iv = oxicrypto_rand::random_bytes(IV_LEN).map_err(|e| NetError::Crypto {
        reason: format!("random: {e}"),
    })?;
    let mut sealed = vec![0u8; assertion_xml.len() + TAG_LEN];
    let length = oxicrypto_aead::Aes256Gcm
        .seal(
            &content_key,
            &iv,
            &[],
            assertion_xml.as_bytes(),
            &mut sealed,
        )
        .map_err(|e| NetError::Crypto {
            reason: format!("AES-GCM: {e}"),
        })?;
    sealed.truncate(length);
    let mut cipher = iv;
    cipher.extend_from_slice(&sealed);
    let wrapped = public
        .rsa_oaep_encrypt(&content_key)
        .map_err(|e| NetError::Crypto {
            reason: format!("RSA-OAEP: {e}"),
        })?;
    Ok(format!(
        "<saml:EncryptedAssertion xmlns:saml=\"{SAML_NS}\">\
         <xenc:EncryptedData xmlns:xenc=\"{XENC_NS}\" Type=\"{TYPE_ELEMENT}\">\
         <xenc:EncryptionMethod Algorithm=\"{AES256_GCM}\"/>\
         <ds:KeyInfo xmlns:ds=\"{DSIG_NS}\"><xenc:EncryptedKey>\
         <xenc:EncryptionMethod Algorithm=\"{RSA_OAEP_11}\">\
         <ds:DigestMethod Algorithm=\"{SHA256}\"/>\
         <xenc11:MGF xmlns:xenc11=\"{XENC11_NS}\" Algorithm=\"{MGF1_SHA256}\"/>\
         </xenc:EncryptionMethod>\
         <xenc:CipherData><xenc:CipherValue>{}</xenc:CipherValue></xenc:CipherData>\
         </xenc:EncryptedKey></ds:KeyInfo>\
         <xenc:CipherData><xenc:CipherValue>{}</xenc:CipherValue></xenc:CipherData>\
         </xenc:EncryptedData></saml:EncryptedAssertion>",
        encode_base64(&wrapped),
        encode_base64(&cipher)
    ))
}
