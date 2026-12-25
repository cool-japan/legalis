//! Intel's signed collateral for SGX quotes: TCB info (version 3) and QE
//! identity (version 2), as served by the Provisioning Certification
//! Service, API version 4 (`/sgx/certification/v4/tcb` and
//! `/sgx/certification/v4/qe/identity`). Fetching it is the caller's part.
//!
//! # Checks
//!
//! 1. The signing certificate is issued directly by a pinned anchor (the
//!    Intel SGX Root CA) and valid at the clock's time under the verifier's
//!    revocation policy. PCK certificates are one level deeper and cannot
//!    sign collateral.
//! 2. Each document is signed by it (ECDSA P-256 / SHA-256 over the exact
//!    bytes of the document), was issued before and is to be updated after
//!    the clock's time.
//! 3. TCB info: FMSPC and PCE id equal those of the PCK certificate. The
//!    platform's status is that of the first TCB level whose 16 component
//!    SVNs and PCE SVN are all reached by those of the PCK certificate.
//! 4. QE identity: MRSIGNER, ISVPRODID, and MISCSELECT and ATTRIBUTES under
//!    their masks equal those of the QE report; the status is that of the
//!    first level whose ISVSVN the QE reaches.
//! 5. The two are combined to the worse one. `Revoked` is refused; every
//!    other status except `UpToDate` needs
//!    [`SgxDcapVerifier::accept_tcb_status`](super::sgx::SgxDcapVerifier::accept_tcb_status).

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use legalis_crypto::encoding::hex_decode;
use legalis_crypto::external::{ExternalKeyType, ExternalPublicKey};
use legalis_net::x509::Certificate;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::chain::{ChainPolicy, field, le_u16};
use super::der::{Der, OCTET_STRING, OID};
use super::sgx::verify_p256;
use super::{CertificateRevocation, SgxTcb, SgxTcbStatus};
use crate::error::VerifierError;

/// The largest collateral document accepted: 1 MiB (real ones have about
/// 10 KiB).
pub const MAX_COLLATERAL_LEN: usize = 1024 * 1024;

/// A document signed by Intel, with the certificates of its signer. It is
/// checked when a quote is verified.
#[derive(Debug, Clone)]
pub struct SignedCollateral {
    body: String,
    signature: Vec<u8>,
    issuer_chain: Vec<Certificate>,
}

#[derive(Deserialize)]
struct Response<'a> {
    #[serde(borrow, rename = "tcbInfo")]
    tcb_info: Option<&'a RawValue>,
    #[serde(borrow, rename = "enclaveIdentity")]
    enclave_identity: Option<&'a RawValue>,
    signature: String,
}

impl SignedCollateral {
    /// The unchanged JSON response of the service (`{"tcbInfo": ...,
    /// "signature": ...}` or `{"enclaveIdentity": ..., "signature": ...}`)
    /// and the PEM certificates of its issuer chain header, after
    /// percent-decoding, the signing certificate first.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when one cannot be read.
    pub fn from_response(json: &str, issuer_chain_pem: &[u8]) -> Result<Self, VerifierError> {
        check_len(json)?;
        let response: Response<'_> = serde_json::from_str(json)
            .map_err(|e| VerifierError::invalid_input(format!("SGX collateral response: {e}")))?;
        let body = match (response.tcb_info, response.enclave_identity) {
            (Some(body), None) | (None, Some(body)) => body.get(),
            _ => {
                return Err(VerifierError::invalid_input(
                    "SGX collateral response: needs one of tcbInfo and enclaveIdentity",
                ));
            }
        };
        Self::from_parts(body, &response.signature, issuer_chain_pem)
    }

    /// The document (the exact text that was signed), its signature in
    /// hexadecimal and the PEM certificates of the signer.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when one cannot be read.
    pub fn from_parts(
        body: &str,
        signature_hex: &str,
        issuer_chain_pem: &[u8],
    ) -> Result<Self, VerifierError> {
        check_len(body)?;
        let signature = hex_decode(signature_hex)
            .ok()
            .filter(|s| s.len() == 64)
            .ok_or_else(|| {
                VerifierError::invalid_input("SGX collateral: the signature is not 64 hex bytes")
            })?;
        let issuer_chain = Certificate::chain_from_pem(issuer_chain_pem).map_err(|e| {
            VerifierError::invalid_input(format!("SGX collateral issuer chain: {e}"))
        })?;
        Ok(Self {
            body: body.to_string(),
            signature,
            issuer_chain,
        })
    }

    /// Checks signer, signature and validity period; returns the parsed
    /// document.
    fn open<'a, T: Deserialize<'a>>(
        &'a self,
        what: &str,
        chain: &ChainPolicy,
    ) -> Result<(T, Vec<CertificateRevocation>), VerifierError> {
        let (signer, intermediates) = self.issuer_chain.split_first().ok_or_else(|| {
            VerifierError::invalid_input(format!("{what}: no signing certificate"))
        })?;
        let path = chain.validate(what, signer, intermediates, ExternalKeyType::EcP256)?;
        if path.subjects.len() != 2 {
            return Err(VerifierError::Crypto(format!(
                "{what}: the signing certificate is not issued by the trust anchor itself"
            )));
        }
        let key: &ExternalPublicKey = &path.key;
        verify_p256(key, what, self.body.as_bytes(), &self.signature)?;
        let malformed = |e: serde_json::Error| VerifierError::invalid_input(format!("{what}: {e}"));
        let period: Period = serde_json::from_str(&self.body).map_err(malformed)?;
        let now = chain.now();
        if now < period.issue_date || now >= period.next_update {
            return Err(VerifierError::Crypto(format!(
                "{what} is valid from {} to {}, not at {now}",
                period.issue_date, period.next_update
            )));
        }
        let document = serde_json::from_str(&self.body).map_err(malformed)?;
        Ok((document, path.revocation))
    }
}

fn check_len(text: &str) -> Result<(), VerifierError> {
    if text.len() > MAX_COLLATERAL_LEN {
        return Err(VerifierError::invalid_input(format!(
            "SGX collateral of {} bytes exceeds {MAX_COLLATERAL_LEN}",
            text.len()
        )));
    }
    Ok(())
}

/// The collateral for one platform family.
#[derive(Debug, Clone)]
pub struct SgxCollateral {
    tcb_info: SignedCollateral,
    qe_identity: SignedCollateral,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Period {
    issue_date: DateTime<Utc>,
    next_update: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TcbInfo {
    id: String,
    version: u32,
    fmspc: String,
    pce_id: String,
    tcb_type: u32,
    tcb_evaluation_data_number: u32,
    tcb_levels: Vec<Level<PlatformTcb>>,
}

#[derive(Deserialize)]
struct Level<T> {
    tcb: T,
    #[serde(rename = "tcbDate")]
    date: String,
    #[serde(rename = "tcbStatus")]
    status: SgxTcbStatus,
    #[serde(default, rename = "advisoryIDs")]
    advisories: Vec<String>,
}

#[derive(Deserialize)]
struct PlatformTcb {
    sgxtcbcomponents: [Component; 16],
    pcesvn: u16,
}

#[derive(Deserialize)]
struct Component {
    svn: u8,
}

#[derive(Deserialize)]
struct QeTcb {
    isvsvn: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QeIdentity {
    id: String,
    version: u32,
    tcb_evaluation_data_number: u32,
    miscselect: String,
    miscselect_mask: String,
    attributes: String,
    attributes_mask: String,
    mrsigner: String,
    isvprodid: u16,
    tcb_levels: Vec<Level<QeTcb>>,
}

fn fixed<const N: usize>(what: &str, hex: &str) -> Result<[u8; N], VerifierError> {
    hex_decode(hex)
        .ok()
        .and_then(|bytes| <[u8; N]>::try_from(bytes).ok())
        .ok_or_else(|| {
            VerifierError::invalid_input(format!("SGX collateral: {what} is not {N} hex bytes"))
        })
}

/// The platform of a PCK certificate: the SGX extensions of *Intel SGX PCK
/// Certificate and Certificate Revocation List Profile Specification*.
#[derive(Debug, PartialEq, Eq)]
struct PckPlatform {
    components: [u8; 16],
    pce_svn: u16,
    pce_id: [u8; 2],
    fmspc: [u8; 6],
}

/// 1.2.840.113741.1.13.1
const SGX_EXTENSIONS: &str = "1.2.840.113741.1.13.1";
const SGX_EXTENSIONS_OID: [u8; 9] = [0x2A, 0x86, 0x48, 0x86, 0xF8, 0x4D, 0x01, 0x0D, 0x01];

/// The arcs of `oid` below the SGX extensions.
fn arcs(oid: &[u8]) -> &[u8] {
    oid.strip_prefix(&SGX_EXTENSIONS_OID[..]).unwrap_or(&[])
}

impl PckPlatform {
    fn of(pck: &Certificate) -> Result<Self, VerifierError> {
        let extension = pck
            .extensions()
            .iter()
            .find(|e| e.oid() == SGX_EXTENSIONS)
            .ok_or_else(|| {
                VerifierError::Crypto(
                    "the PCK certificate has no SGX extension (FMSPC, TCB)".to_string(),
                )
            })?;
        Self::parse(extension.value())
    }

    fn parse(der: &[u8]) -> Result<Self, VerifierError> {
        const WHAT: &str = "SGX extension of the PCK certificate";
        let mut components = [None; 16];
        let mut pce_svn = None;
        let mut pce_id = None;
        let mut fmspc = None;
        let duplicate = || VerifierError::invalid_input(format!("{WHAT}: a field occurs twice"));
        let octets = |der: &mut Der<'_>| der.expect(OCTET_STRING).map(<[u8]>::to_vec);

        let mut outer = Der::new(WHAT, der);
        let mut fields = outer.sequence()?;
        outer.finish()?;
        while !fields.is_empty() {
            let mut entry = fields.sequence()?;
            match arcs(entry.expect(OID)?) {
                [2] => {
                    let mut tcb = entry.sequence()?;
                    while !tcb.is_empty() {
                        let mut part = tcb.sequence()?;
                        match arcs(part.expect(OID)?) {
                            [2, n @ 1..=16] => {
                                let slot = &mut components[usize::from(*n) - 1];
                                if slot.replace(part.u8()?).is_some() {
                                    return Err(duplicate());
                                }
                            }
                            [2, 17] => {
                                if pce_svn.replace(part.u16()?).is_some() {
                                    return Err(duplicate());
                                }
                            }
                            // CPUSVN and later additions.
                            _ => continue,
                        }
                        part.finish()?;
                    }
                    entry.finish()?;
                }
                [3] => {
                    if pce_id.replace(octets(&mut entry)?).is_some() {
                        return Err(duplicate());
                    }
                    entry.finish()?;
                }
                [4] => {
                    if fmspc.replace(octets(&mut entry)?).is_some() {
                        return Err(duplicate());
                    }
                    entry.finish()?;
                }
                // PPID, SGX type, platform instance, configuration.
                _ => {}
            }
        }
        let missing = || {
            VerifierError::invalid_input(format!("{WHAT}: a field is missing or has a wrong size"))
        };
        let mut svns = [0u8; 16];
        for (svn, component) in svns.iter_mut().zip(components) {
            *svn = component.ok_or_else(missing)?;
        }
        Ok(Self {
            components: svns,
            pce_svn: pce_svn.ok_or_else(missing)?,
            pce_id: pce_id.and_then(|v| v.try_into().ok()).ok_or_else(missing)?,
            fmspc: fmspc.and_then(|v| v.try_into().ok()).ok_or_else(missing)?,
        })
    }
}

/// Platform and quoting enclave together, as Intel's quote verification
/// library combines them.
fn combine(platform: SgxTcbStatus, qe: SgxTcbStatus) -> SgxTcbStatus {
    use SgxTcbStatus::*;
    match (platform, qe) {
        (Revoked, _) | (_, Revoked) => Revoked,
        (status, UpToDate) => status,
        (UpToDate | SWHardeningNeeded | OutOfDate, OutOfDate) => OutOfDate,
        // The QE identity knows only UpToDate, OutOfDate and Revoked; any
        // other status is treated as the worst one that is not a
        // revocation.
        _ => OutOfDateConfigurationNeeded,
    }
}

impl SgxCollateral {
    /// The TCB info for the platform's FMSPC and the QE identity.
    #[must_use]
    pub fn new(tcb_info: SignedCollateral, qe_identity: SignedCollateral) -> Self {
        Self {
            tcb_info,
            qe_identity,
        }
    }

    /// Evaluates the platform of `pck` and the quoting enclave of
    /// `qe_report` (see the [module documentation](self)).
    pub(super) fn evaluate(
        &self,
        chain: &ChainPolicy,
        pck: &Certificate,
        qe_report: &[u8],
    ) -> Result<SgxTcb, VerifierError> {
        let (info, mut signer_revocation) = self.tcb_info.open::<TcbInfo>("SGX TCB info", chain)?;
        if info.id != "SGX" || info.version != 3 || info.tcb_type != 0 {
            return Err(VerifierError::unsupported(format!(
                "TCB info {:?} version {} type {} (only SGX, version 3, type 0)",
                info.id, info.version, info.tcb_type
            )));
        }
        let platform = PckPlatform::of(pck)?;
        if fixed::<6>("fmspc", &info.fmspc)? != platform.fmspc
            || fixed::<2>("pceId", &info.pce_id)? != platform.pce_id
        {
            return Err(VerifierError::Crypto(
                "the TCB info is for another platform (FMSPC or PCE id)".to_string(),
            ));
        }
        let level = info
            .tcb_levels
            .iter()
            .find(|level| {
                platform.pce_svn >= level.tcb.pcesvn
                    && platform
                        .components
                        .iter()
                        .zip(&level.tcb.sgxtcbcomponents)
                        .all(|(have, need)| *have >= need.svn)
            })
            .ok_or_else(|| {
                VerifierError::Crypto(
                    "the platform reaches no TCB level of Intel's TCB info".to_string(),
                )
            })?;

        let (identity, revocation) = self
            .qe_identity
            .open::<QeIdentity>("SGX QE identity", chain)?;
        signer_revocation.extend(revocation);
        if identity.id != "QE" || identity.version != 2 {
            return Err(VerifierError::unsupported(format!(
                "enclave identity {:?} version {} (only QE, version 2)",
                identity.id, identity.version
            )));
        }
        let masked = |offset: usize, mask: &[u8], expected: &[u8]| {
            field(qe_report, offset, mask.len())
                .iter()
                .zip(mask)
                .zip(expected)
                .all(|((have, mask), want)| have & mask == want & mask)
        };
        // Intel writes MISCSELECT and its mask as numbers, the report has
        // them in little-endian order.
        let number = |what: &str, hex: &str| {
            fixed::<4>(what, hex).map(|mut bytes| {
                bytes.reverse();
                bytes
            })
        };
        let miscselect = number("miscselect", &identity.miscselect)?;
        let miscselect_mask = number("miscselectMask", &identity.miscselect_mask)?;
        let attributes: [u8; 16] = fixed("attributes", &identity.attributes)?;
        let attributes_mask: [u8; 16] = fixed("attributesMask", &identity.attributes_mask)?;
        let mrsigner: [u8; 32] = fixed("mrsigner", &identity.mrsigner)?;
        if field(qe_report, 128, 32) != mrsigner
            || le_u16(qe_report, 256) != identity.isvprodid
            || !masked(16, &miscselect_mask, &miscselect)
            || !masked(48, &attributes_mask, &attributes)
        {
            return Err(VerifierError::Crypto(
                "the quoting enclave is not the one of Intel's QE identity".to_string(),
            ));
        }
        let qe_svn = le_u16(qe_report, 258);
        let qe_level = identity
            .tcb_levels
            .iter()
            .find(|level| qe_svn >= level.tcb.isvsvn)
            .ok_or_else(|| {
                VerifierError::Crypto(
                    "the quoting enclave reaches no TCB level of Intel's QE identity".to_string(),
                )
            })?;

        let advisories: BTreeSet<&String> = level
            .advisories
            .iter()
            .chain(&qe_level.advisories)
            .collect();
        Ok(SgxTcb {
            status: combine(level.status, qe_level.status),
            platform_status: level.status,
            qe_status: qe_level.status,
            tcb_date: level.date.clone(),
            advisories: advisories.into_iter().cloned().collect(),
            evaluation_data_number: info
                .tcb_evaluation_data_number
                .min(identity.tcb_evaluation_data_number),
            signer_revocation,
        })
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_worse_status_wins() {
        use SgxTcbStatus::*;
        assert_eq!(combine(UpToDate, UpToDate), UpToDate);
        assert_eq!(combine(SWHardeningNeeded, UpToDate), SWHardeningNeeded);
        assert_eq!(combine(UpToDate, OutOfDate), OutOfDate);
        assert_eq!(
            combine(ConfigurationNeeded, OutOfDate),
            OutOfDateConfigurationNeeded
        );
        assert_eq!(combine(UpToDate, Revoked), Revoked);
        assert_eq!(combine(Revoked, UpToDate), Revoked);
    }

    /// The extension and collateral of a real platform, mutated.
    fn mutated(valid: Vec<u8>) -> impl Strategy<Value = Vec<u8>> {
        (
            prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..5),
            prop::option::weighted(0.2, any::<prop::sample::Index>()),
        )
            .prop_map(move |(changes, cut)| {
                let mut bytes = valid.clone();
                for (index, value) in changes {
                    let i = index.index(bytes.len());
                    bytes[i] = value;
                }
                if let Some(cut) = cut {
                    bytes.truncate(cut.index(bytes.len()));
                }
                bytes
            })
    }

    fn real_extension() -> Vec<u8> {
        let quote = include_bytes!("testdata/sgx_v3_quote.bin");
        let start = quote
            .windows(10)
            .position(|w| w == b"-----BEGIN")
            .expect("a certificate chain");
        let chain = Certificate::chain_from_pem(&quote[start..]).expect("a PEM chain");
        chain[0]
            .extensions()
            .iter()
            .find(|e| e.oid() == SGX_EXTENSIONS)
            .expect("a PCK certificate")
            .value()
            .to_vec()
    }

    fn real_document(key: &str) -> Vec<u8> {
        let all: serde_json::Value =
            serde_json::from_slice(include_bytes!("testdata/sgx_collateral.json")).expect("JSON");
        all[key].as_str().expect("text").as_bytes().to_vec()
    }

    #[test]
    fn a_real_pck_extension_is_read() {
        let platform = PckPlatform::parse(&real_extension()).expect("a valid extension");
        assert_eq!(
            platform.components,
            [11, 11, 2, 2, 255, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(platform.pce_svn, 13);
        assert_eq!(platform.fmspc, [0x00, 0xA0, 0x67, 0x11, 0, 0]);
    }

    proptest! {
        #[test]
        fn mutated_extensions_never_panic(bytes in mutated(real_extension())) {
            let _ = PckPlatform::parse(&bytes);
        }

        #[test]
        fn mutated_collateral_never_panics(
            info in mutated(real_document("tcb_info")),
            identity in mutated(real_document("qe_identity")),
        ) {
            let info = String::from_utf8_lossy(&info);
            let identity = String::from_utf8_lossy(&identity);
            let _ = serde_json::from_str::<TcbInfo>(&info);
            let _ = serde_json::from_str::<QeIdentity>(&identity);
            let response = format!("{{\"tcbInfo\":{info},\"signature\":\"{}\"}}", "00".repeat(64));
            let _ = SignedCollateral::from_response(&response, b"");
        }

        #[test]
        fn arbitrary_extensions_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..300)) {
            prop_assert!(PckPlatform::parse(&bytes).is_err());
        }
    }
}
