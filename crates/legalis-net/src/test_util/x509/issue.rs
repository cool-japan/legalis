//! Certificate and CRL encoding for the x509 test PKI.

use std::sync::Arc;
use std::time::SystemTime;

use crate::asn1::{Oid, Tag, Writer, format_x509_time};
use crate::error::NetError;
use crate::x509::oids;
use crate::x509::{
    Certificate, KeyPurpose, KeyUsageBit, Purpose, RevocationReason, SoftwareSigner,
};

use super::{DAY, KeyKind, TestKey, pki_error, purpose_profile};

/// A name-constraint subtree of a test CA.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Subtree {
    /// A `dNSName` subtree.
    Dns(String),
    /// An `rfc822Name` subtree.
    Email(String),
    /// A `uniformResourceIdentifier` host subtree.
    Uri(String),
    /// An `iPAddress` subtree: address followed by mask.
    Ip(Vec<u8>),
    /// A `directoryName` subtree (`CN=...,O=...` text).
    Directory(String),
    /// A `registeredID` subtree (dotted OID), a form path validation
    /// cannot process.
    RegisteredId(String),
}

/// What a test certificate should contain.
#[derive(Debug, Clone)]
pub struct CertificateSpec {
    subject: String,
    kind: KeyKind,
    key: Option<Arc<TestKey>>,
    ca: bool,
    basic_constraints: Option<Option<bool>>,
    path_len: Option<u32>,
    key_usage: Option<Vec<KeyUsageBit>>,
    eku: Vec<KeyPurpose>,
    eku_critical: bool,
    not_before: SystemTime,
    not_after: SystemTime,
    dns: Vec<String>,
    emails: Vec<String>,
    uris: Vec<String>,
    permitted: Vec<Subtree>,
    excluded: Vec<Subtree>,
    crl_urls: Vec<String>,
    policies: Vec<String>,
    extensions: Vec<(String, bool, Vec<u8>)>,
}

impl CertificateSpec {
    fn base(subject: &str, kind: KeyKind) -> Self {
        let now = SystemTime::now();
        Self {
            subject: subject.to_string(),
            kind,
            key: None,
            ca: false,
            basic_constraints: None,
            path_len: None,
            key_usage: None,
            eku: Vec::new(),
            eku_critical: false,
            not_before: now.checked_sub(DAY).unwrap_or(now),
            not_after: now.checked_add(DAY * 365).unwrap_or(now),
            dns: Vec::new(),
            emails: Vec::new(),
            uris: Vec::new(),
            permitted: Vec::new(),
            excluded: Vec::new(),
            crl_urls: Vec::new(),
            policies: Vec::new(),
            extensions: Vec::new(),
        }
    }

    /// A CA certificate (`keyCertSign`, `cRLSign`).
    pub fn ca(subject: &str, kind: KeyKind) -> Self {
        Self::base(subject, kind).make_ca()
    }

    /// An end-entity certificate fit for `purpose`.
    pub fn end_entity(subject: &str, kind: KeyKind, purpose: &Purpose) -> Self {
        let (eku, critical) = purpose_profile(purpose);
        let acceptable = purpose.acceptable_key_usage();
        let signing: Vec<KeyUsageBit> = acceptable
            .iter()
            .copied()
            .filter(|b| {
                matches!(
                    b,
                    KeyUsageBit::DigitalSignature | KeyUsageBit::ContentCommitment
                )
            })
            .collect();
        let key_usage = if acceptable.is_empty() {
            vec![KeyUsageBit::DigitalSignature]
        } else if signing.is_empty() {
            acceptable.to_vec()
        } else {
            signing
        };
        let mut spec = Self::base(subject, kind);
        spec.key_usage = Some(key_usage);
        spec.eku = eku;
        spec.eku_critical = critical;
        spec
    }

    pub(crate) fn make_ca(mut self) -> Self {
        self.ca = true;
        if self.key_usage.is_none() {
            self.key_usage = Some(vec![
                KeyUsageBit::DigitalSignature,
                KeyUsageBit::KeyCertSign,
                KeyUsageBit::CrlSign,
            ]);
        }
        self
    }

    pub(crate) fn key_kind(&self) -> KeyKind {
        self.kind
    }

    pub(crate) fn existing_key(&self) -> Option<Arc<TestKey>> {
        self.key.clone()
    }

    pub(crate) fn crl_urls(&self) -> &[String] {
        &self.crl_urls
    }

    /// Use an existing key instead of generating one.
    #[must_use]
    pub fn with_key(mut self, key: Arc<TestKey>) -> Self {
        self.key = Some(key);
        self
    }

    /// Validity relative to now, in days (negative = past).
    #[must_use]
    pub fn validity_days(mut self, from: i64, to: i64) -> Self {
        let now = SystemTime::now();
        let at = |days: i64| {
            let by = DAY * u32::try_from(days.unsigned_abs()).unwrap_or(u32::MAX);
            if days < 0 {
                now.checked_sub(by).unwrap_or(now)
            } else {
                now.checked_add(by).unwrap_or(now)
            }
        };
        self.not_before = at(from);
        self.not_after = at(to);
        self
    }

    /// Absolute validity.
    #[must_use]
    pub fn validity(mut self, not_before: SystemTime, not_after: SystemTime) -> Self {
        self.not_before = not_before;
        self.not_after = not_after;
        self
    }

    /// `pathLenConstraint`.
    #[must_use]
    pub fn path_len(mut self, len: u32) -> Self {
        self.path_len = Some(len);
        self
    }

    /// Override the `basicConstraints` extension: `None` omits it,
    /// `Some(flag)` writes `cA` as `flag` (for certificates that must not
    /// be acceptable issuers even when a [`super::TestCa`] issues with
    /// them).
    #[must_use]
    pub fn basic_constraints(mut self, ca: Option<bool>) -> Self {
        self.basic_constraints = Some(ca);
        self
    }

    /// Replace the key usage (`None` omits the extension).
    #[must_use]
    pub fn key_usage(mut self, bits: Option<&[KeyUsageBit]>) -> Self {
        self.key_usage = bits.map(<[KeyUsageBit]>::to_vec);
        self
    }

    /// Replace the extended key usage (empty omits it).
    #[must_use]
    pub fn extended_key_usage(mut self, purposes: &[KeyPurpose], critical: bool) -> Self {
        self.eku = purposes.to_vec();
        self.eku_critical = critical;
        self
    }

    /// Add a DNS subject alternative name.
    #[must_use]
    pub fn dns_name(mut self, name: &str) -> Self {
        self.dns.push(name.to_string());
        self
    }

    /// Add an e-mail subject alternative name.
    #[must_use]
    pub fn email(mut self, email: &str) -> Self {
        self.emails.push(email.to_string());
        self
    }

    /// Add a URI subject alternative name.
    #[must_use]
    pub fn uri(mut self, uri: &str) -> Self {
        self.uris.push(uri.to_string());
        self
    }

    /// Add a permitted name-constraint subtree.
    #[must_use]
    pub fn permit(mut self, subtree: Subtree) -> Self {
        self.permitted.push(subtree);
        self
    }

    /// Add an excluded name-constraint subtree.
    #[must_use]
    pub fn exclude(mut self, subtree: Subtree) -> Self {
        self.excluded.push(subtree);
        self
    }

    /// Add a CRL distribution point URL.
    #[must_use]
    pub fn crl_url(mut self, url: impl Into<String>) -> Self {
        self.crl_urls.push(url.into());
        self
    }

    /// Add a certificate policy (dotted OID).
    #[must_use]
    pub fn policy(mut self, oid: &str) -> Self {
        self.policies.push(oid.to_string());
        self
    }

    /// Add an arbitrary extension (DER value).
    #[must_use]
    pub fn extension(mut self, oid: &str, critical: bool, value: &[u8]) -> Self {
        self.extensions
            .push((oid.to_string(), critical, value.to_vec()));
        self
    }
}

fn oid(dotted: &str) -> Result<Vec<u8>, NetError> {
    Oid::parse(dotted)
        .map(|o| o.content().to_vec())
        .ok_or_else(|| pki_error("OID", dotted))
}

/// Encode RFC 4514 text (`CN=a,O=b`: most specific first) as a DER
/// `Name` (most significant first, so the text reads back unchanged).
/// Values must not contain `,` or `=`; every RDN has one attribute.
pub(crate) fn encode_name(text: &str) -> Result<Vec<u8>, NetError> {
    let mut rdns = Vec::new();
    for part in text
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .rev()
    {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| pki_error("name", part))?;
        let (attr, tag) = match key.trim().to_ascii_uppercase().as_str() {
            "CN" => (oids::AT_COMMON_NAME, Tag::UTF8_STRING),
            "O" => (oids::AT_ORGANIZATION, Tag::UTF8_STRING),
            "OU" => (oids::AT_ORGANIZATIONAL_UNIT, Tag::UTF8_STRING),
            "C" => (oids::AT_COUNTRY, Tag::PRINTABLE_STRING),
            "L" => (oids::AT_LOCALITY, Tag::UTF8_STRING),
            "ST" => (oids::AT_STATE, Tag::UTF8_STRING),
            "STREET" => (oids::AT_STREET, Tag::UTF8_STRING),
            "SERIALNUMBER" => (oids::AT_SERIAL_NUMBER, Tag::PRINTABLE_STRING),
            "EMAILADDRESS" => (oids::AT_EMAIL_ADDRESS, Tag::IA5_STRING),
            "DC" => (oids::AT_DOMAIN_COMPONENT, Tag::IA5_STRING),
            "UID" => (oids::AT_USER_ID, Tag::UTF8_STRING),
            other => return Err(pki_error("name attribute", other)),
        };
        let value = value.trim().to_string();
        let mut w = Writer::new();
        w.constructed(Tag::SET, |w| {
            w.sequence(|w| {
                w.oid(attr);
                w.tlv(tag, value.as_bytes());
            });
        });
        rdns.push(w.into_bytes());
    }
    let mut w = Writer::new();
    w.sequence(|w| {
        for rdn in &rdns {
            w.raw(rdn);
        }
    });
    Ok(w.into_bytes())
}

/// A DER named BIT STRING for the key usage bits.
fn key_usage_bits(bits: &[KeyUsageBit]) -> Vec<u8> {
    let mut mask: u16 = 0;
    for &bit in bits {
        mask |= 1 << bit.bit();
    }
    if mask == 0 {
        return vec![0];
    }
    let highest = 15 - mask.leading_zeros() as usize;
    let bytes = highest / 8 + 1;
    let unused = 7 - (highest % 8);
    let mut out = vec![0_u8; bytes + 1];
    out[0] = u8::try_from(unused).unwrap_or(0);
    for bit in 0..=highest {
        if mask & (1 << bit) != 0 {
            out[1 + bit / 8] |= 0x80 >> (bit % 8);
        }
    }
    out
}

fn key_identifier(spki: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut id = crate::digest::sha256(spki)?.to_vec();
    id.truncate(20);
    Ok(id)
}

fn extension(w: &mut Writer, oid: &[u8], critical: bool, value: &[u8]) {
    w.sequence(|w| {
        w.oid(oid);
        if critical {
            w.boolean(Tag::BOOLEAN, true);
        }
        w.octets(Tag::OCTET_STRING, value);
    });
}

fn der(body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    body(&mut w);
    w.into_bytes()
}

fn general_subtree(w: &mut Writer, subtree: &Subtree) -> Result<(), NetError> {
    let base = match subtree {
        Subtree::Dns(name) => der(|w| w.tlv(Tag::context(2, false), name.as_bytes())),
        Subtree::Email(name) => der(|w| w.tlv(Tag::context(1, false), name.as_bytes())),
        Subtree::Uri(host) => der(|w| w.tlv(Tag::context(6, false), host.as_bytes())),
        Subtree::Ip(bytes) => der(|w| w.tlv(Tag::context(7, false), bytes)),
        Subtree::Directory(text) => {
            let name = encode_name(text)?;
            der(|w| w.constructed(Tag::context(4, true), |w| w.raw(&name)))
        }
        Subtree::RegisteredId(dotted) => {
            let id = oid(dotted)?;
            der(|w| w.tlv(Tag::context(8, false), &id))
        }
    };
    w.sequence(|w| w.raw(&base));
    Ok(())
}

fn crl_distribution_point(w: &mut Writer, url: &str) {
    w.sequence(|w| {
        w.constructed(Tag::context(0, true), |w| {
            w.constructed(Tag::context(0, true), |w| {
                w.tlv(Tag::context(6, false), url.as_bytes());
            });
        });
    });
}

/// Encode and sign a certificate. `issuer` is `None` for a self-signed
/// root (then `signer` holds the subject's own key).
pub(crate) fn encode(
    spec: &CertificateSpec,
    spki: &[u8],
    issuer: Option<&Certificate>,
    serial: &[u8],
    signer: &SoftwareSigner,
) -> Result<Vec<u8>, NetError> {
    use crate::x509::RawSigner as _;
    let subject = encode_name(&spec.subject)?;
    let issuer_name = match issuer {
        Some(cert) => cert.subject().as_der().to_vec(),
        None => subject.clone(),
    };
    let own_key_id = key_identifier(spki)?;
    let issuer_key_id = match issuer {
        Some(cert) => cert
            .subject_key_identifier()
            .map(<[u8]>::to_vec)
            .ok_or_else(|| pki_error("issuer", "no subject key identifier"))?,
        None => own_key_id.clone(),
    };
    let algorithm = signer.signature_algorithm();
    let algorithm_der = algorithm.algorithm_identifier_der();
    let (not_before_tag, not_before) = format_x509_time(spec.not_before)?;
    let (not_after_tag, not_after) = format_x509_time(spec.not_after)?;

    let mut extensions: Vec<Vec<u8>> = Vec::new();
    let mut push = |oid: &[u8], critical: bool, value: Vec<u8>| {
        extensions.push(der(|w| extension(w, oid, critical, &value)));
    };
    let ca_flag = match spec.basic_constraints {
        Some(over) => over,
        None => Some(spec.ca),
    };
    if let Some(ca_flag) = ca_flag {
        push(
            oids::EXT_BASIC_CONSTRAINTS,
            true,
            der(|w| {
                w.sequence(|w| {
                    if ca_flag {
                        w.boolean(Tag::BOOLEAN, true);
                        if let Some(len) = spec.path_len {
                            w.integer_i64(Tag::INTEGER, i64::from(len));
                        }
                    }
                });
            }),
        );
    }
    if let Some(bits) = &spec.key_usage {
        let encoded = key_usage_bits(bits);
        push(
            oids::EXT_KEY_USAGE,
            true,
            der(|w| w.tlv(Tag::BIT_STRING, &encoded)),
        );
    }
    if !spec.eku.is_empty() {
        let mut purposes = Vec::new();
        for p in &spec.eku {
            purposes.push(oid(&p.oid())?);
        }
        push(
            oids::EXT_EXTENDED_KEY_USAGE,
            spec.eku_critical,
            der(|w| {
                w.sequence(|w| {
                    for p in &purposes {
                        w.oid(p);
                    }
                });
            }),
        );
    }
    push(
        oids::EXT_SUBJECT_KEY_ID,
        false,
        der(|w| w.octets(Tag::OCTET_STRING, &own_key_id)),
    );
    push(
        oids::EXT_AUTHORITY_KEY_ID,
        false,
        der(|w| w.sequence(|w| w.octets(Tag::context(0, false), &issuer_key_id))),
    );
    if !(spec.dns.is_empty() && spec.emails.is_empty() && spec.uris.is_empty()) {
        push(
            oids::EXT_SUBJECT_ALT_NAME,
            false,
            der(|w| {
                w.sequence(|w| {
                    for e in &spec.emails {
                        w.tlv(Tag::context(1, false), e.as_bytes());
                    }
                    for d in &spec.dns {
                        w.tlv(Tag::context(2, false), d.as_bytes());
                    }
                    for u in &spec.uris {
                        w.tlv(Tag::context(6, false), u.as_bytes());
                    }
                });
            }),
        );
    }
    if !(spec.permitted.is_empty() && spec.excluded.is_empty()) {
        let mut permitted = Writer::new();
        for s in &spec.permitted {
            general_subtree(&mut permitted, s)?;
        }
        let permitted = permitted.into_bytes();
        let mut excluded = Writer::new();
        for s in &spec.excluded {
            general_subtree(&mut excluded, s)?;
        }
        let excluded = excluded.into_bytes();
        push(
            oids::EXT_NAME_CONSTRAINTS,
            true,
            der(|w| {
                w.sequence(|w| {
                    if !permitted.is_empty() {
                        w.constructed(Tag::context(0, true), |w| w.raw(&permitted));
                    }
                    if !excluded.is_empty() {
                        w.constructed(Tag::context(1, true), |w| w.raw(&excluded));
                    }
                });
            }),
        );
    }
    if !spec.crl_urls.is_empty() {
        push(
            oids::EXT_CRL_DISTRIBUTION_POINTS,
            false,
            der(|w| {
                w.sequence(|w| {
                    for url in &spec.crl_urls {
                        crl_distribution_point(w, url);
                    }
                });
            }),
        );
    }
    if !spec.policies.is_empty() {
        let mut ids = Vec::new();
        for p in &spec.policies {
            ids.push(oid(p)?);
        }
        push(
            oids::EXT_CERTIFICATE_POLICIES,
            false,
            der(|w| {
                w.sequence(|w| {
                    for id in &ids {
                        w.sequence(|w| w.oid(id));
                    }
                });
            }),
        );
    }
    for (dotted, critical, value) in &spec.extensions {
        let id = oid(dotted)?;
        push(&id, *critical, value.clone());
    }

    let tbs = der(|w| {
        w.sequence(|w| {
            w.constructed(Tag::context(0, true), |w| w.integer_i64(Tag::INTEGER, 2));
            w.tlv(Tag::INTEGER, serial);
            w.raw(&algorithm_der);
            w.raw(&issuer_name);
            w.sequence(|w| {
                w.tlv(not_before_tag, not_before.as_bytes());
                w.tlv(not_after_tag, not_after.as_bytes());
            });
            w.raw(&subject);
            w.raw(spki);
            w.constructed(Tag::context(3, true), |w| {
                w.sequence(|w| {
                    for e in &extensions {
                        w.raw(e);
                    }
                });
            });
        });
    });
    let signature = signer.sign_now(&tbs)?;
    Ok(der(|w| {
        w.sequence(|w| {
            w.raw(&tbs);
            w.raw(&algorithm_der);
            w.bit_string(&signature);
        });
    }))
}

/// Encode and sign a CRL.
pub(crate) fn encode_crl(
    issuer: &Certificate,
    signer: &SoftwareSigner,
    this_update: SystemTime,
    next_update: Option<SystemTime>,
    entries: &[(Vec<u8>, SystemTime, Option<RevocationReason>)],
    number: u64,
    idp_url: Option<&str>,
) -> Result<Vec<u8>, NetError> {
    use crate::x509::RawSigner as _;
    let algorithm_der = signer.signature_algorithm().algorithm_identifier_der();
    let (this_tag, this_text) = format_x509_time(this_update)?;
    let next = match next_update {
        Some(t) => Some(format_x509_time(t)?),
        None => None,
    };
    let mut revoked = Vec::new();
    for (serial, time, reason) in entries {
        let (tag, text) = format_x509_time(*time)?;
        revoked.push(der(|w| {
            w.sequence(|w| {
                w.integer_unsigned(serial);
                w.tlv(tag, text.as_bytes());
                if let Some(reason) = reason {
                    let value = der(|w| {
                        w.integer_i64(Tag::ENUMERATED, i64::from(reason.code()));
                    });
                    w.sequence(|w| extension(w, oids::EXT_CRL_REASON, false, &value));
                }
            });
        }));
    }
    let key_id = issuer
        .subject_key_identifier()
        .map(<[u8]>::to_vec)
        .ok_or_else(|| pki_error("CRL issuer", "no subject key identifier"))?;
    let tbs = der(|w| {
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, 1);
            w.raw(&algorithm_der);
            w.raw(issuer.subject().as_der());
            w.tlv(this_tag, this_text.as_bytes());
            if let Some((tag, text)) = &next {
                w.tlv(*tag, text.as_bytes());
            }
            if !revoked.is_empty() {
                w.sequence(|w| {
                    for r in &revoked {
                        w.raw(r);
                    }
                });
            }
            w.constructed(Tag::context(0, true), |w| {
                w.sequence(|w| {
                    let aki = der(|w| w.sequence(|w| w.octets(Tag::context(0, false), &key_id)));
                    extension(w, oids::EXT_AUTHORITY_KEY_ID, false, &aki);
                    let number_der = der(|w| w.integer_unsigned(&number.to_be_bytes()));
                    extension(w, oids::EXT_CRL_NUMBER, false, &number_der);
                    if let Some(url) = idp_url {
                        let idp = der(|w| {
                            w.sequence(|w| {
                                w.constructed(Tag::context(0, true), |w| {
                                    w.constructed(Tag::context(0, true), |w| {
                                        w.tlv(Tag::context(6, false), url.as_bytes());
                                    });
                                });
                            });
                        });
                        extension(w, oids::EXT_ISSUING_DISTRIBUTION_POINT, true, &idp);
                    }
                });
            });
        });
    });
    let signature = signer.sign_now(&tbs)?;
    Ok(der(|w| {
        w.sequence(|w| {
            w.raw(&tbs);
            w.raw(&algorithm_der);
            w.bit_string(&signature);
        });
    }))
}
