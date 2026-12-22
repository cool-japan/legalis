//! Creation of CMS `SignedData` messages.

use std::fmt;
use std::sync::Arc;

use crate::asn1::{Oid, Tag, Writer};
use crate::error::NetError;
use crate::http::{Clock, SystemClock};
use crate::tsa::HashAlgorithm;
use crate::x509::algorithm::{AlgorithmPolicy, SignatureAlgorithm};
use crate::x509::certificate::Certificate;
use crate::x509::crl::Crl;
use crate::x509::digest::{DigestAlgorithm, write_digest_algorithm_absent};
use crate::x509::error::X509Error;
use crate::x509::oids;
use crate::x509::signer::RawSigner;

use super::SignedData;
use super::attributes;
use super::parse::{MAX_CERTIFICATES, MAX_CRLS, MAX_SIGNERS};

/// One signer of a new message: a [`RawSigner`] and its certificate.
#[derive(Clone)]
pub struct CmsSigner {
    signer: Arc<dyn RawSigner>,
    certificate: Certificate,
    chain: Vec<Certificate>,
    digest: Option<DigestAlgorithm>,
    key_id: bool,
}

impl fmt::Debug for CmsSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CmsSigner")
            .field("algorithm", &self.signer.signature_algorithm())
            .field("certificate", &self.certificate)
            .field("chain", &self.chain.len())
            .finish_non_exhaustive()
    }
}

impl CmsSigner {
    /// `signer` signing as the holder of `certificate`.
    pub fn new(signer: Arc<dyn RawSigner>, certificate: Certificate) -> Self {
        Self {
            signer,
            certificate,
            chain: Vec::new(),
            digest: None,
            key_id: false,
        }
    }

    /// Intermediate certificates to include with the signer certificate.
    #[must_use]
    pub fn chain(mut self, certificates: impl IntoIterator<Item = Certificate>) -> Self {
        self.chain.extend(certificates);
        self
    }

    /// The digest algorithm of the message-digest attribute (default: the
    /// signature algorithm's hash; SHA-512 for Ed25519 (RFC 8419) and
    /// ML-DSA (RFC 9882)).
    #[must_use]
    pub fn digest(mut self, digest: HashAlgorithm) -> Self {
        self.digest = Some(DigestAlgorithm::from(digest));
        self
    }

    /// Identify the certificate by its subject key identifier instead of
    /// issuer and serial number (`SignerInfo` version 3).
    #[must_use]
    pub fn identify_by_key_id(mut self) -> Self {
        self.key_id = true;
        self
    }
}

/// Builds a CMS `SignedData` message.
///
/// Each signer signs DER signed attributes: content type, message digest,
/// signing time (from the injected clock, unless turned off), an ESS
/// signing-certificate v2 attribute naming its certificate, and an RFC
/// 6211 algorithm-protection attribute. Every signature is checked with
/// the signer's certificate before the message is returned, so a key that
/// does not belong to its certificate is reported, not emitted.
#[derive(Debug, Clone)]
pub struct SignedDataBuilder {
    content: Vec<u8>,
    content_type: Vec<u8>,
    detached: bool,
    signers: Vec<CmsSigner>,
    certificates: Vec<Certificate>,
    crls: Vec<Crl>,
    clock: Arc<dyn Clock>,
    signing_time: bool,
    signed_attributes: bool,
    signing_certificate: bool,
    error: Option<String>,
}

fn default_digest(algorithm: SignatureAlgorithm) -> Result<DigestAlgorithm, X509Error> {
    if algorithm.is_legacy() {
        return Err(X509Error::refused(format!(
            "{algorithm} is accepted for verifying old signatures only"
        )));
    }
    Ok(algorithm.digest().unwrap_or(DigestAlgorithm::Sha512))
}

impl SignedDataBuilder {
    /// A message over `content` (content type `id-data`).
    pub fn new(content: impl Into<Vec<u8>>) -> Self {
        Self {
            content: content.into(),
            content_type: oids::DATA.to_vec(),
            detached: false,
            signers: Vec::new(),
            certificates: Vec::new(),
            crls: Vec::new(),
            clock: Arc::new(SystemClock),
            signing_time: true,
            signed_attributes: true,
            signing_certificate: true,
            error: None,
        }
    }

    /// The content type (dotted OID).
    #[must_use]
    pub fn content_type(mut self, oid: &str) -> Self {
        match Oid::parse(oid) {
            Some(o) => self.content_type = o.content().to_vec(),
            None => self.error = Some(format!("{oid:?} is not a dotted OID")),
        }
        self
    }

    /// Leave the content out of the message (a detached signature).
    #[must_use]
    pub fn detached(mut self) -> Self {
        self.detached = true;
        self
    }

    /// Add a signer.
    #[must_use]
    pub fn signer(mut self, signer: CmsSigner) -> Self {
        self.signers.push(signer);
        self
    }

    /// Include an additional certificate.
    #[must_use]
    pub fn certificate(mut self, certificate: Certificate) -> Self {
        self.certificates.push(certificate);
        self
    }

    /// Include a CRL.
    #[must_use]
    pub fn crl(mut self, crl: Crl) -> Self {
        self.crls.push(crl);
        self
    }

    /// The clock of the signing-time attribute (default: system time).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Omit the signing-time attribute.
    #[must_use]
    pub fn without_signing_time(mut self) -> Self {
        self.signing_time = false;
        self
    }

    /// Omit the ESS signing-certificate v2 attribute (RFC 5035), as
    /// `openssl cms -sign` does without `-cades`. Without it the signature
    /// does not bind the signer's certificate: another certificate for the
    /// same key can be substituted, so verifiers that rely on the
    /// certificate's purpose or identity refuse such messages
    /// ([`super::CmsVerifier::require_signing_certificate`]). Only for
    /// interoperability with verifiers that cannot process the attribute.
    #[must_use]
    pub fn without_signing_certificate(mut self) -> Self {
        self.signing_certificate = false;
        self
    }

    /// Sign the content directly, without signed attributes (allowed for
    /// `id-data` content only).
    #[must_use]
    pub fn without_signed_attributes(mut self) -> Self {
        self.signed_attributes = false;
        self
    }

    /// Sign and encode.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a signer;
    /// [`NetError::InvalidRequest`] for a bad content type or limits;
    /// [`X509Error::KeyMismatch`] when a signature does not verify with
    /// its certificate; whatever a [`RawSigner`] reports.
    pub async fn build(self) -> Result<SignedData, NetError> {
        if let Some(error) = self.error {
            return Err(NetError::invalid_request(error));
        }
        if self.signers.is_empty() {
            return Err(NetError::not_configured("CMS signer"));
        }
        if self.signers.len() > MAX_SIGNERS {
            return Err(NetError::invalid_request(format!(
                "at most {MAX_SIGNERS} signers"
            )));
        }
        if !self.signed_attributes && self.content_type != oids::DATA {
            return Err(NetError::invalid_request(
                "signed attributes are required for content other than id-data",
            ));
        }
        let now = self.clock.wall_time();
        let mut digests: Vec<Vec<u8>> = Vec::new();
        let mut signer_infos: Vec<Vec<u8>> = Vec::new();
        let mut certificates: Vec<Vec<u8>> = Vec::new();
        let mut any_key_id = false;
        let mut push_certificate = |der: &[u8]| {
            if !certificates.iter().any(|c| c.as_slice() == der) {
                certificates.push(der.to_vec());
            }
        };
        for signer in &self.signers {
            let algorithm = signer.signer.signature_algorithm();
            let digest = match signer.digest {
                Some(d) => d,
                None => default_digest(algorithm)?,
            };
            AlgorithmPolicy::default().check_signature(algorithm)?;
            let signature_algorithm_der = algorithm.algorithm_identifier_der();
            let (message, signed_attributes) = if self.signed_attributes {
                // Never create what the verifier refuses (RFC 9882 Table 1).
                if !super::verify::ml_dsa_digest_ok(algorithm, digest) {
                    return Err(X509Error::refused(format!(
                        "{} is too weak a digest for {} (RFC 9882 Table 1)",
                        digest.name(),
                        algorithm
                    ))
                    .into());
                }
                let message_digest = digest.digest(&self.content)?;
                let set = attributes::build(
                    &self.content_type,
                    &message_digest,
                    self.signing_time.then_some(now),
                    self.signing_certificate.then_some(&signer.certificate),
                    digest,
                    &signature_algorithm_der,
                )?;
                let mut tagged = set.clone();
                if let Some(first) = tagged.first_mut() {
                    *first = 0xa0;
                }
                (set, Some(tagged))
            } else {
                (self.content.clone(), None)
            };
            let signature = signer.signer.sign(&message).await?;
            signer
                .certificate
                .verify_signature_with(algorithm, &message, &signature, &AlgorithmPolicy::default())
                .map_err(|_| X509Error::KeyMismatch {
                    reason: format!(
                        "the {algorithm} signature does not verify with the certificate of {}",
                        signer.certificate.subject()
                    ),
                })?;

            let mut digest_id = Writer::new();
            write_digest_algorithm_absent(&mut digest_id, digest.oid());
            let digest_id = digest_id.into_bytes();
            if !digests.contains(&digest_id) {
                digests.push(digest_id.clone());
            }
            let key_id = if signer.key_id {
                Some(
                    signer
                        .certificate
                        .subject_key_identifier()
                        .ok_or_else(|| {
                            NetError::invalid_request(
                                "the signer certificate has no subject key identifier",
                            )
                        })?
                        .to_vec(),
                )
            } else {
                None
            };
            any_key_id |= key_id.is_some();
            let (issuer_range, _) = signer.certificate.issuer_and_serial_ranges();
            let issuer = signer
                .certificate
                .as_der()
                .get(issuer_range)
                .unwrap_or_default()
                .to_vec();
            let serial = signer.certificate.serial_der_content().to_vec();
            let mut w = Writer::new();
            w.sequence(|w| {
                match &key_id {
                    Some(id) => {
                        w.integer_i64(Tag::INTEGER, 3);
                        w.octets(Tag::context(0, false), id);
                    }
                    None => {
                        w.integer_i64(Tag::INTEGER, 1);
                        w.sequence(|w| {
                            w.raw(&issuer);
                            w.tlv(Tag::INTEGER, &serial);
                        });
                    }
                }
                w.raw(&digest_id);
                if let Some(attrs) = &signed_attributes {
                    w.raw(attrs);
                }
                w.raw(&signature_algorithm_der);
                w.octets(Tag::OCTET_STRING, &signature);
            });
            signer_infos.push(w.into_bytes());
            push_certificate(signer.certificate.as_der());
            for c in &signer.chain {
                push_certificate(c.as_der());
            }
        }
        for c in &self.certificates {
            push_certificate(c.as_der());
        }
        if certificates.len() > MAX_CERTIFICATES || self.crls.len() > MAX_CRLS {
            return Err(NetError::invalid_request(format!(
                "at most {MAX_CERTIFICATES} certificates and {MAX_CRLS} CRLs"
            )));
        }
        // RFC 5652 section 5.1.
        let version = if any_key_id || self.content_type != oids::DATA {
            3
        } else {
            1
        };
        let crls: Vec<Vec<u8>> = self.crls.iter().map(|c| c.as_der().to_vec()).collect();
        let mut w = Writer::new();
        w.sequence(|w| {
            w.oid(oids::SIGNED_DATA);
            w.constructed(Tag::context(0, true), |w| {
                w.sequence(|w| {
                    w.integer_i64(Tag::INTEGER, version);
                    w.set_of_sorted(Tag::SET, digests);
                    w.sequence(|w| {
                        w.oid(&self.content_type);
                        if !self.detached {
                            w.constructed(Tag::context(0, true), |w| {
                                w.octets(Tag::OCTET_STRING, &self.content);
                            });
                        }
                    });
                    w.set_of_sorted(Tag::context(0, true), certificates);
                    if !crls.is_empty() {
                        w.set_of_sorted(Tag::context(1, true), crls);
                    }
                    w.set_of_sorted(Tag::SET, signer_infos);
                });
            });
        });
        Ok(SignedData::parse(&w.into_bytes())?)
    }
}
