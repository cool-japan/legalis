//! Building `TimeStampResp` messages: the `TSTInfo`, the CMS `SignedData`
//! and its signed attributes, with the scripted defects.

use std::time::SystemTime;

use crate::asn1::{Tag, Writer, format_generalized_time};
use crate::error::NetError;
use crate::tsa::{
    Certificate, DigestAlgorithm, FailureInfo, HashAlgorithm, TimeStampRequest, oids,
    write_digest_algorithm,
};

use super::TsaMisbehaviour;
use super::pki::MockPki;

/// id-data, 1.2.840.113549.1.7.1 (the wrong content type).
const DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];

/// The settings that shape every token.
pub(super) struct Profile<'a> {
    pub(super) policy: &'a [u8],
    pub(super) other_policy: &'a [u8],
    pub(super) ess_v1: bool,
    pub(super) key_id: bool,
}

fn attribute(kind: &[u8], value: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.sequence(|w| {
        w.oid(kind);
        w.constructed(Tag::SET, value);
    });
    w.into_bytes()
}

/// A `TimeStampResp` with a non-granted status.
pub(super) fn rejection(fail: FailureInfo, text: &str) -> Vec<u8> {
    let bit = fail.bit();
    let index = usize::try_from(bit / 8).unwrap_or(0);
    let mut bytes = vec![0_u8; index + 1];
    bytes[index] = 0x80 >> (bit % 8);
    let unused = u8::try_from(7 - bit % 8).unwrap_or(0);
    let mut content = vec![unused];
    content.extend_from_slice(&bytes);
    let mut w = Writer::new();
    w.sequence(|w| {
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, 2);
            w.sequence(|w| w.tlv(Tag::UTF8_STRING, text.as_bytes()));
            w.tlv(Tag::BIT_STRING, &content);
        });
    });
    w.into_bytes()
}

fn flip_last(bytes: &mut [u8]) {
    if let Some(last) = bytes.last_mut() {
        *last ^= 0x01;
    }
}

/// Issue a granted response for `request`.
pub(super) fn grant(
    pki: &MockPki,
    profile: &Profile<'_>,
    request: &TimeStampRequest,
    serial: u64,
    gen_time: SystemTime,
    fault: Option<&TsaMisbehaviour>,
) -> Result<Vec<u8>, NetError> {
    let gen_time = match fault {
        Some(TsaMisbehaviour::SkewedGenTime(by)) => gen_time.checked_add(*by).unwrap_or(gen_time),
        _ => gen_time,
    };
    let time = format_generalized_time(gen_time)?;

    // TSTInfo.
    let mut digest = request.message_imprint().digest().to_vec();
    if matches!(fault, Some(TsaMisbehaviour::WrongImprint)) {
        flip_last(&mut digest);
    }
    let policy = match (fault, request.policy()) {
        (Some(TsaMisbehaviour::WrongPolicy), _) => profile.other_policy.to_vec(),
        (_, Some(dotted)) => crate::asn1::Oid::parse(dotted)
            .map(|o| o.content().to_vec())
            .unwrap_or_else(|| profile.policy.to_vec()),
        (_, None) => profile.policy.to_vec(),
    };
    let mut nonce = request.nonce().map(<[u8]>::to_vec);
    match fault {
        Some(TsaMisbehaviour::WrongNonce) => {
            if let Some(n) = nonce.as_mut() {
                flip_last(n);
            }
        }
        Some(TsaMisbehaviour::OmitNonce) => nonce = None,
        _ => {}
    }
    let algorithm = request.message_imprint().algorithm();
    let mut w = Writer::new();
    w.sequence(|w| {
        w.integer_i64(Tag::INTEGER, 1);
        w.oid(&policy);
        w.sequence(|w| {
            write_digest_algorithm(w, hash_oid(algorithm));
            w.octets(Tag::OCTET_STRING, &digest);
        });
        w.integer_unsigned(&serial.to_be_bytes());
        w.tlv(Tag::GENERALIZED_TIME, time.as_bytes());
        w.sequence(|w| w.integer_i64(Tag::INTEGER, 1));
        if let Some(n) = &nonce {
            w.integer_unsigned(n);
        }
    });
    let tst_info = w.into_bytes();

    // The certificate the token claims (and carries).
    let cert_der = match fault {
        Some(TsaMisbehaviour::ExpiredCertificate) => &pki.expired,
        Some(TsaMisbehaviour::WrongPurposeCertificate) => &pki.wrong_purpose,
        Some(TsaMisbehaviour::NonCriticalEku) => &pki.non_critical_eku,
        Some(TsaMisbehaviour::UntrustedSigner) => &pki.untrusted,
        _ => &pki.signer,
    };
    let cert = Certificate::parse(cert_der).map_err(NetError::from)?;
    let (digest_oid, signature_oid, null_params) = pki.key.algorithms();
    let digest_alg = DigestAlgorithm::from_oid(digest_oid).ok_or_else(|| NetError::Crypto {
        reason: "mock TSA: unknown digest".to_string(),
    })?;

    // Signed attributes.
    let content_digest = if matches!(fault, Some(TsaMisbehaviour::WrongMessageDigest)) {
        digest_alg.digest(b"some other content")?
    } else {
        digest_alg.digest(&tst_info)?
    };
    let content_type = if matches!(fault, Some(TsaMisbehaviour::WrongContentType)) {
        DATA
    } else {
        oids::CT_TST_INFO
    };
    // The certificate the ESS attribute hashes, and the one its
    // issuerSerial names (normally both the signer's).
    let hashed = if matches!(fault, Some(TsaMisbehaviour::WrongSigningCertificate)) {
        &pki.ca
    } else {
        cert_der
    };
    let named = if matches!(fault, Some(TsaMisbehaviour::WrongIssuerSerial)) {
        &pki.ca
    } else {
        cert_der
    };
    // A wrong hash is sent without issuerSerial, so only the hash can
    // reveal it.
    let with_issuer_serial = !matches!(fault, Some(TsaMisbehaviour::WrongSigningCertificate));
    let mut attributes = vec![
        attribute(oids::ATTR_CONTENT_TYPE, |w| w.oid(content_type)),
        attribute(oids::ATTR_MESSAGE_DIGEST, |w| {
            w.octets(Tag::OCTET_STRING, &content_digest);
        }),
    ];
    if !matches!(fault, Some(TsaMisbehaviour::OmitSigningCertificate)) {
        let named_cert = Certificate::parse(named).map_err(NetError::from)?;
        let (kind, hash) = if profile.ess_v1 {
            (
                oids::ATTR_SIGNING_CERTIFICATE,
                DigestAlgorithm::Sha1.digest(hashed)?,
            )
        } else {
            (
                oids::ATTR_SIGNING_CERTIFICATE_V2,
                HashAlgorithm::Sha256.digest(hashed)?,
            )
        };
        attributes.push(attribute(kind, |w| {
            w.sequence(|w| {
                w.sequence(|w| {
                    w.sequence(|w| {
                        w.octets(Tag::OCTET_STRING, &hash);
                        if with_issuer_serial {
                            w.sequence(|w| {
                                w.sequence(|w| {
                                    w.constructed(Tag::context(4, true), |w| {
                                        w.raw(named_cert.issuer);
                                    });
                                });
                                w.tlv(Tag::INTEGER, named_cert.serial);
                            });
                        }
                    });
                });
            });
        }));
    }
    let mut set = Writer::new();
    set.set_of_sorted(Tag::SET, attributes);
    let mut signed_attributes = set.into_bytes();
    let mut signature = pki.key.sign(&signed_attributes)?;
    if matches!(fault, Some(TsaMisbehaviour::BadSignature)) {
        let middle = signature.len() / 2;
        if let Some(b) = signature.get_mut(middle) {
            *b ^= 0x40;
        }
    }
    if let Some(first) = signed_attributes.first_mut() {
        *first = 0xa0;
    }

    let include_certificates =
        request.cert_req() && !matches!(fault, Some(TsaMisbehaviour::OmitCertificates));
    let ski = cert.subject_key_id().map(<[u8]>::to_vec);
    let use_key_id = profile.key_id && ski.is_some();

    let mut w = Writer::new();
    w.sequence(|w| {
        w.sequence(|w| w.integer_i64(Tag::INTEGER, 0));
        w.sequence(|w| {
            w.oid(oids::SIGNED_DATA);
            w.constructed(Tag::context(0, true), |w| {
                w.sequence(|w| {
                    w.integer_i64(Tag::INTEGER, 3);
                    w.constructed(Tag::SET, |w| write_digest_algorithm(w, digest_oid));
                    w.sequence(|w| {
                        w.oid(oids::CT_TST_INFO);
                        w.constructed(Tag::context(0, true), |w| {
                            w.octets(Tag::OCTET_STRING, &tst_info);
                        });
                    });
                    if include_certificates {
                        w.constructed(Tag::context(0, true), |w| w.raw(cert_der));
                    }
                    w.constructed(Tag::SET, |w| {
                        w.sequence(|w| {
                            match (&ski, use_key_id) {
                                (Some(id), true) => {
                                    w.integer_i64(Tag::INTEGER, 3);
                                    w.octets(Tag::context(0, false), id);
                                }
                                _ => {
                                    w.integer_i64(Tag::INTEGER, 1);
                                    w.sequence(|w| {
                                        w.raw(cert.issuer);
                                        w.tlv(Tag::INTEGER, cert.serial);
                                    });
                                }
                            }
                            write_digest_algorithm(w, digest_oid);
                            w.raw(&signed_attributes);
                            w.sequence(|w| {
                                w.oid(signature_oid);
                                if null_params {
                                    w.null();
                                }
                            });
                            w.octets(Tag::OCTET_STRING, &signature);
                        });
                    });
                });
            });
        });
    });
    Ok(w.into_bytes())
}

fn hash_oid(algorithm: HashAlgorithm) -> &'static [u8] {
    algorithm.oid_bytes()
}
