//! Run-time PKI of the mock TSA: a CA, the time-stamping signer, and the
//! deliberately broken variants of the signer certificate (same key).

use std::time::{Duration, SystemTime};

use rcgen::{
    BasicConstraints, CertificateParams, CustomExtension, DistinguishedName, DnType, IsCa, Issuer,
    KeyIdMethod, KeyUsagePurpose, PublicKeyData, SerialNumber, SigningKey,
};

use crate::asn1::Writer;
use crate::civil_time::CivilTime;
use crate::error::NetError;
use crate::test_util::x509::TestCa;
use crate::tsa::{HashAlgorithm, oids};

const DAY: Duration = Duration::from_secs(86_400);
/// id-kp-serverAuth, for the wrongly-purposed certificate.
const KP_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

/// The key algorithm of the mock TSA's signing key.
///
/// The CA is always ECDSA P-256; only the time-stamping key varies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TsaKeyType {
    /// ECDSA P-256 with SHA-256 (default; fast to generate).
    #[default]
    EcdsaP256,
    /// Ed25519 (RFC 8419), message digest SHA-512.
    Ed25519,
    /// RSA-2048 PKCS #1 v1.5 with SHA-256 (key generation takes a moment).
    Rsa2048,
}

pub(super) enum SignerKey {
    P256(oxitls_rcgen::OxiEcdsaP256Key),
    Ed25519(oxitls_rcgen::OxiEd25519Key),
    Rsa(Box<oxitls_rcgen::OxiRsa2048Key>),
}

fn pki_error(what: &str, err: impl std::fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("mock TSA: {what}: {err}"),
    }
}

impl SignerKey {
    fn generate(kind: TsaKeyType) -> Result<Self, NetError> {
        Ok(match kind {
            TsaKeyType::EcdsaP256 => Self::P256(
                oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("P-256 key", e))?,
            ),
            TsaKeyType::Ed25519 => Self::Ed25519(
                oxitls_rcgen::OxiEd25519Key::generate().map_err(|e| pki_error("Ed25519 key", e))?,
            ),
            TsaKeyType::Rsa2048 => Self::Rsa(Box::new(
                oxitls_rcgen::OxiRsa2048Key::generate().map_err(|e| pki_error("RSA key", e))?,
            )),
        })
    }

    pub(super) fn sign(&self, message: &[u8]) -> Result<Vec<u8>, NetError> {
        let signed = match self {
            Self::P256(k) => k.sign(message),
            Self::Ed25519(k) => k.sign(message),
            Self::Rsa(k) => k.as_ref().sign(message),
        };
        signed.map_err(|e| pki_error("signing", e))
    }

    fn spki(&self) -> Vec<u8> {
        match self {
            Self::P256(k) => k.subject_public_key_info(),
            Self::Ed25519(k) => k.subject_public_key_info(),
            Self::Rsa(k) => k.as_ref().subject_public_key_info(),
        }
    }

    /// `(digestAlgorithm, signatureAlgorithm, NULL signature parameters)`.
    pub(super) fn algorithms(&self) -> (&'static [u8], &'static [u8], bool) {
        match self {
            Self::P256(_) => (oids::SHA256, oids::ECDSA_SHA256, false),
            Self::Ed25519(_) => (oids::SHA512, oids::ED25519, false),
            Self::Rsa(_) => (oids::SHA256, oids::SHA256_WITH_RSA, true),
        }
    }
}

fn signed_by(
    params: &CertificateParams,
    subject: &SignerKey,
    issuer: &Issuer<'_, &oxitls_rcgen::OxiEcdsaP256Key>,
) -> Result<Vec<u8>, NetError> {
    let cert = match subject {
        SignerKey::P256(k) => params.signed_by(k, issuer),
        SignerKey::Ed25519(k) => params.signed_by(k, issuer),
        SignerKey::Rsa(k) => params.signed_by(k.as_ref(), issuer),
    };
    Ok(cert
        .map_err(|e| pki_error("certificate", e))?
        .der()
        .to_vec())
}

fn ymd(time: SystemTime) -> Result<(i32, u8, u8), NetError> {
    let civil = CivilTime::from_system_time(time)?;
    Ok((
        i32::try_from(civil.year).map_err(|e| pki_error("year", e))?,
        u8::try_from(civil.month).map_err(|e| pki_error("month", e))?,
        u8::try_from(civil.day).map_err(|e| pki_error("day", e))?,
    ))
}

fn shifted(now: SystemTime, days: i32) -> SystemTime {
    let by = DAY * days.unsigned_abs();
    let moved = if days < 0 {
        now.checked_sub(by)
    } else {
        now.checked_add(by)
    };
    moved.unwrap_or(now)
}

/// The 20-byte key identifier (truncated SHA-256 of the SPKI).
fn key_id(spki: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut digest = HashAlgorithm::Sha256.digest(spki)?;
    digest.truncate(20);
    Ok(digest)
}

fn eku_extension(purpose: &[u8], critical: bool) -> CustomExtension {
    let mut w = Writer::new();
    w.sequence(|w| w.oid(purpose));
    let mut ext = CustomExtension::from_oid_content(&[2, 5, 29, 37], w.into_bytes());
    ext.set_criticality(critical);
    ext
}

fn params(
    common_name: &str,
    serial: u64,
    from: SystemTime,
    to: SystemTime,
    ski: Vec<u8>,
) -> Result<CertificateParams, NetError> {
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    name.push(DnType::OrganizationName, "legalis-net mock TSA");
    params.distinguished_name = name;
    params.serial_number = Some(SerialNumber::from(serial));
    let (y, m, d) = ymd(from)?;
    params.not_before = rcgen::date_time_ymd(y, m, d);
    let (y, m, d) = ymd(to)?;
    params.not_after = rcgen::date_time_ymd(y, m, d);
    params.key_identifier_method = KeyIdMethod::PreSpecified(ski);
    Ok(params)
}

/// Every certificate of the mock TSA, DER encoded.
pub(super) struct MockPki {
    pub(super) key: SignerKey,
    pub(super) ca: Vec<u8>,
    /// The CA of `ca` as a signer of CRLs.
    pub(super) crl_issuer: TestCa,
    pub(super) signer: Vec<u8>,
    pub(super) expired: Vec<u8>,
    pub(super) wrong_purpose: Vec<u8>,
    pub(super) non_critical_eku: Vec<u8>,
    pub(super) untrusted: Vec<u8>,
}

/// Leaf certificate variants, all for the same key.
enum Leaf {
    Good,
    Expired,
    WrongPurpose,
    NonCriticalEku,
}

impl MockPki {
    pub(super) fn generate(kind: TsaKeyType, now: SystemTime) -> Result<Self, NetError> {
        let ca_key =
            oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("CA key", e))?;
        let other_ca_key =
            oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("CA key", e))?;
        let key = SignerKey::generate(kind)?;
        let signer_ski = key_id(&key.spki())?;

        let ca_params = |name: &str, key: &oxitls_rcgen::OxiEcdsaP256Key| {
            let mut p = params(
                name,
                1,
                shifted(now, -2),
                shifted(now, 3653),
                key_id(&key.subject_public_key_info())?,
            )?;
            p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            Ok::<_, NetError>(p)
        };
        let root_params = ca_params("Mock TSA Root", &ca_key)?;
        let ca = root_params
            .self_signed(&ca_key)
            .map_err(|e| pki_error("CA certificate", e))?
            .der()
            .to_vec();
        let crl_issuer =
            TestCa::from_parts(&ca, ca_key.pkcs8_der(), ca_key.subject_public_key_info())?;
        let other_params = ca_params("Untrusted TSA Root", &other_ca_key)?;
        let issuer = Issuer::from_params(&root_params, &ca_key);
        let other_issuer = Issuer::from_params(&other_params, &other_ca_key);

        let leaf = |variant: Leaf, serial: u64| {
            let (from, to) = match variant {
                Leaf::Expired => (shifted(now, -30), shifted(now, -2)),
                _ => (shifted(now, -1), shifted(now, 3650)),
            };
            let mut p = params(
                "Mock Time-Stamping Unit",
                serial,
                from,
                to,
                signer_ski.clone(),
            )?;
            p.is_ca = IsCa::ExplicitNoCa;
            p.key_usages = vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::ContentCommitment,
            ];
            p.custom_extensions.push(match variant {
                Leaf::WrongPurpose => eku_extension(KP_SERVER_AUTH, true),
                Leaf::NonCriticalEku => eku_extension(oids::KP_TIME_STAMPING, false),
                _ => eku_extension(oids::KP_TIME_STAMPING, true),
            });
            Ok::<_, NetError>(p)
        };
        let signer = signed_by(&leaf(Leaf::Good, 0x1001)?, &key, &issuer)?;
        let expired = signed_by(&leaf(Leaf::Expired, 0x1002)?, &key, &issuer)?;
        let wrong_purpose = signed_by(&leaf(Leaf::WrongPurpose, 0x1003)?, &key, &issuer)?;
        let non_critical_eku = signed_by(&leaf(Leaf::NonCriticalEku, 0x1004)?, &key, &issuer)?;
        let untrusted = signed_by(&leaf(Leaf::Good, 0x1005)?, &key, &other_issuer)?;
        Ok(Self {
            key,
            ca,
            crl_issuer,
            signer,
            expired,
            wrong_purpose,
            non_critical_eku,
            untrusted,
        })
    }
}
