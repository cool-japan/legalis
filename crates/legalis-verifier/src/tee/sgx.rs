//! Intel SGX ECDSA (DCAP) quotes, version 3.
//!
//! The layout follows *Intel SGX ECDSA Quote Library API*, appendix A
//! "ECDSA Quote Format" (quote version 3, attestation key type 2 =
//! ECDSA-256-with-P-256, certification data type 5 = PCK certificate chain
//! in PEM):
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 48 | quote header: version (2), attestation key type (2), reserved (4), QE SVN (2), PCE SVN (2), QE vendor id (16), user data (20) |
//! | 48 | 384 | ISV enclave report body |
//! | 432 | 4 | signature data length |
//! | 436 | ... | ISV report signature (64, `r ‖ s`), attestation public key (64, `x ‖ y`), QE report body (384), QE report signature (64), QE authentication data (2 + n), certification data type (2), size (4) and data |
//!
//! Report body (*Intel SDM* vol. 3D, `REPORTBODY`): CPUSVN at 0 (16),
//! MISCSELECT at 16, ATTRIBUTES at 48 (16; flag bit 1 = DEBUG), MRENCLAVE
//! at 64 (32), MRSIGNER at 128 (32), ISVPRODID at 256, ISVSVN at 258,
//! REPORTDATA at 320 (64).
//!
//! # Checks, in order
//!
//! 1. Exact structure: version 3, key type 2, Intel's QE vendor id, the
//!    signature data length equal to the rest of the quote, no trailing
//!    bytes, certification data type 5, at most [`MAX_QUOTE_LEN`] bytes.
//! 2. The PCK certificate chain validates to a pinned anchor (the Intel SGX
//!    Root CA, configured by the caller) at the clock's time under the
//!    caller's revocation policy, and the PCK key is a P-256 key.
//! 3. The QE report is signed by the PCK key (ECDSA P-256 / SHA-256).
//! 4. The QE report data is SHA-256(attestation key ‖ QE authentication
//!    data) followed by 32 zero bytes: the attestation key belongs to that
//!    quoting enclave.
//! 5. Header and ISV report body are signed by the attestation key.
//! 6. Policy: MRENCLAVE / MRSIGNER / ISVPRODID as configured (at least one
//!    measurement is required), ISVSVN at least the minimum, no DEBUG
//!    enclave unless allowed, optional QE identity (MRSIGNER, ISVPRODID),
//!    and the report data equal to the expected value.
//!
//! 7. TCB: platform and quoting enclave against Intel's signed collateral
//!    (see [`sgx_collateral`](super::sgx_collateral)), given with
//!    [`SgxDcapVerifier::with_collateral`]. Without it verification fails
//!    as not configured, unless the caller chose
//!    [`SgxDcapVerifier::accept_unevaluated_tcb`]; the report then says
//!    [`TcbEvaluation::NotEvaluated`].
//!
//! Other quote versions (4 and 5, TDX)
//! and certification data types 1 to 4 and 6 are
//! [`VerifierError::Unsupported`].

use std::fmt;
use std::sync::Arc;

use legalis_core::clock::Clock;
use legalis_crypto::external::{
    EcdsaEncoding, ExternalDigest, ExternalKeyType, ExternalPublicKey, ExternalScheme,
};
use legalis_net::x509::{Certificate, PathValidator, RevocationPolicy};

use super::chain::{ChainPolicy, Reader, field, key_policy, le_u16, le_u64};
use super::sgx_collateral::SgxCollateral;
use super::{
    AttestationReport, AttestationVerifier, REPORT_DATA_LEN, SgxTcbStatus, TcbEvaluation, TeeKind,
};
use crate::error::VerifierError;

/// The largest quote accepted: 64 KiB. A version 3 quote with a three
/// certificate PEM chain is about 5 KiB; the bound keeps hostile input
/// small.
pub const MAX_QUOTE_LEN: usize = 64 * 1024;

/// The QE vendor id of Intel's quoting enclave
/// (`939A7233-F79C-4CA9-940A-0DB3957F0607`).
pub const INTEL_QE_VENDOR_ID: [u8; 16] = [
    0x93, 0x9A, 0x72, 0x33, 0xF7, 0x9C, 0x4C, 0xA9, 0x94, 0x0A, 0x0D, 0xB3, 0x95, 0x7F, 0x06, 0x07,
];

const HEADER_LEN: usize = 48;
const REPORT_BODY_LEN: usize = 384;
const SIGNED_LEN: usize = HEADER_LEN + REPORT_BODY_LEN;
const ATTRIBUTE_FLAG_DEBUG: u64 = 0x2;
const CERT_DATA_PCK_CHAIN: u16 = 5;

/// The parsed parts of a quote (borrowed from the quote bytes).
struct Quote<'a> {
    signed: &'a [u8],
    body: &'a [u8],
    isv_signature: &'a [u8],
    attestation_key: &'a [u8],
    qe_report: &'a [u8],
    qe_signature: &'a [u8],
    qe_auth_data: &'a [u8],
    pck_chain_pem: &'a [u8],
}

fn parse(quote: &[u8]) -> Result<Quote<'_>, VerifierError> {
    if quote.len() > MAX_QUOTE_LEN {
        return Err(VerifierError::invalid_input(format!(
            "SGX quote of {} bytes exceeds {MAX_QUOTE_LEN}",
            quote.len()
        )));
    }
    let mut r = Reader::new("SGX quote", quote);
    let version = r.u16_le()?;
    if version != 3 {
        return Err(VerifierError::unsupported(format!(
            "SGX quote version {version} (only version 3 is checked)"
        )));
    }
    let key_type = r.u16_le()?;
    if key_type != 2 {
        return Err(VerifierError::unsupported(format!(
            "SGX attestation key type {key_type} (only 2, ECDSA P-256, is checked)"
        )));
    }
    r.take(4 + 2 + 2)?; // reserved, QE SVN, PCE SVN
    let vendor: [u8; 16] = r.array()?;
    if vendor != INTEL_QE_VENDOR_ID {
        return Err(VerifierError::Crypto(
            "the quote was not made by Intel's quoting enclave (QE vendor id)".to_string(),
        ));
    }
    r.take(20)?; // user data
    let body = r.take(REPORT_BODY_LEN)?;
    let signed = &quote[..SIGNED_LEN.min(quote.len())];
    let signature_len = r.u32_le()? as usize;
    if quote.len() - r.offset() != signature_len {
        return Err(VerifierError::invalid_input(format!(
            "SGX quote: signature data length {signature_len} does not match the {} bytes that \
             follow",
            quote.len() - r.offset()
        )));
    }
    let isv_signature = r.take(64)?;
    let attestation_key = r.take(64)?;
    let qe_report = r.take(REPORT_BODY_LEN)?;
    let qe_signature = r.take(64)?;
    let auth_len = usize::from(r.u16_le()?);
    let qe_auth_data = r.take(auth_len)?;
    let cert_type = r.u16_le()?;
    if cert_type != CERT_DATA_PCK_CHAIN {
        return Err(VerifierError::unsupported(format!(
            "SGX certification data type {cert_type} (only 5, the PCK certificate chain, is \
             checked)"
        )));
    }
    let cert_len = r.u32_le()? as usize;
    let pck_chain_pem = r.take(cert_len)?;
    r.finish()?;
    Ok(Quote {
        signed,
        body,
        isv_signature,
        attestation_key,
        qe_report,
        qe_signature,
        qe_auth_data,
        pck_chain_pem,
    })
}

/// Verifies Intel SGX DCAP version 3 quotes (see the [module
/// documentation](self)).
pub struct SgxDcapVerifier {
    chain: ChainPolicy,
    mr_enclave: Option<[u8; 32]>,
    mr_signer: Option<[u8; 32]>,
    isv_prod_id: Option<u16>,
    min_isv_svn: u16,
    qe_mr_signer: Option<[u8; 32]>,
    qe_isv_prod_id: Option<u16>,
    allow_debug: bool,
    collateral: Option<SgxCollateral>,
    accepted: Vec<SgxTcbStatus>,
    accept_unevaluated: bool,
}

impl fmt::Debug for SgxDcapVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SgxDcapVerifier")
            .field("chain", &self.chain)
            .field(
                "mr_enclave",
                &self
                    .mr_enclave
                    .map(|m| legalis_crypto::encoding::hex_encode(&m)),
            )
            .field(
                "mr_signer",
                &self
                    .mr_signer
                    .map(|m| legalis_crypto::encoding::hex_encode(&m)),
            )
            .field("isv_prod_id", &self.isv_prod_id)
            .field("min_isv_svn", &self.min_isv_svn)
            .field("allow_debug", &self.allow_debug)
            .field("collateral", &self.collateral.is_some())
            .field("accepted", &self.accepted)
            .field("accept_unevaluated", &self.accept_unevaluated)
            .finish_non_exhaustive()
    }
}

impl SgxDcapVerifier {
    /// A verifier that validates PCK chains with `validator` (whose trust
    /// anchors are the pinned Intel SGX Root CA and whose CRLs are the PCK
    /// CRLs the caller trusts) under `revocation`, at `clock`'s time. Add at
    /// least one expected measurement before use.
    #[must_use]
    pub fn new(
        validator: PathValidator,
        revocation: RevocationPolicy,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            chain: ChainPolicy::new(validator, revocation, clock),
            mr_enclave: None,
            mr_signer: None,
            isv_prod_id: None,
            min_isv_svn: 0,
            qe_mr_signer: None,
            qe_isv_prod_id: None,
            allow_debug: false,
            collateral: None,
            accepted: Vec::new(),
            accept_unevaluated: false,
        }
    }

    /// Evaluates the TCB of platform and quoting enclave with Intel's
    /// signed collateral.
    #[must_use]
    pub fn with_collateral(mut self, collateral: SgxCollateral) -> Self {
        self.collateral = Some(collateral);
        self
    }

    /// Accepts platforms with this TCB status besides `UpToDate`.
    /// `Revoked` is never accepted.
    #[must_use]
    pub fn accept_tcb_status(mut self, status: SgxTcbStatus) -> Self {
        self.accepted.push(status);
        self
    }

    /// Accepts quotes without collateral: nothing is then known about
    /// missing security updates of the platform.
    #[must_use]
    pub fn accept_unevaluated_tcb(mut self) -> Self {
        self.accept_unevaluated = true;
        self
    }

    /// Requires this MRENCLAVE (the enclave's code measurement).
    #[must_use]
    pub fn expect_mr_enclave(mut self, mr_enclave: [u8; 32]) -> Self {
        self.mr_enclave = Some(mr_enclave);
        self
    }

    /// Requires this MRSIGNER (the hash of the enclave author's key).
    #[must_use]
    pub fn expect_mr_signer(mut self, mr_signer: [u8; 32]) -> Self {
        self.mr_signer = Some(mr_signer);
        self
    }

    /// Requires this ISVPRODID.
    #[must_use]
    pub fn expect_isv_prod_id(mut self, id: u16) -> Self {
        self.isv_prod_id = Some(id);
        self
    }

    /// Requires ISVSVN to be at least `svn`.
    #[must_use]
    pub fn min_isv_svn(mut self, svn: u16) -> Self {
        self.min_isv_svn = svn;
        self
    }

    /// Requires the quoting enclave's MRSIGNER and ISVPRODID (Intel's QE
    /// identity, taken from collateral the caller trusts).
    #[must_use]
    pub fn expect_qe_identity(mut self, mr_signer: [u8; 32], isv_prod_id: u16) -> Self {
        self.qe_mr_signer = Some(mr_signer);
        self.qe_isv_prod_id = Some(isv_prod_id);
        self
    }

    /// Accepts debug enclaves (whose memory the host can read). Only for
    /// development.
    #[must_use]
    pub fn allow_debug_enclaves(mut self) -> Self {
        self.allow_debug = true;
        self
    }
}

pub(super) fn verify_p256(
    key: &ExternalPublicKey,
    what: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), VerifierError> {
    key.verify(
        &key_policy(),
        &ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Fixed),
        message,
        signature,
    )
    .map_err(|e| VerifierError::Crypto(format!("{what} signature: {e}")))
}

impl AttestationVerifier for SgxDcapVerifier {
    fn kind(&self) -> TeeKind {
        TeeKind::SgxDcap
    }

    fn verify(
        &self,
        evidence: &[u8],
        expected_report_data: &[u8; REPORT_DATA_LEN],
    ) -> Result<AttestationReport, VerifierError> {
        if self.mr_enclave.is_none() && self.mr_signer.is_none() {
            return Err(VerifierError::not_configured(
                "an expected MRENCLAVE or MRSIGNER for SGX quotes",
            ));
        }
        if self.collateral.is_none() && !self.accept_unevaluated {
            return Err(VerifierError::not_configured(
                "Intel's TCB info and QE identity for SGX quotes (with_collateral)",
            ));
        }
        let quote = parse(evidence)?;

        // 2. The PCK chain to the pinned anchor.
        let certificates = Certificate::chain_from_pem(quote.pck_chain_pem)
            .map_err(|e| VerifierError::invalid_input(format!("PCK certificate chain: {e}")))?;
        let (pck, intermediates) = certificates
            .split_first()
            .ok_or_else(|| VerifierError::invalid_input("PCK certificate chain: no certificate"))?;
        let chain = self
            .chain
            .validate("PCK", pck, intermediates, ExternalKeyType::EcP256)?;

        // 3. QE report signed by the PCK key.
        verify_p256(&chain.key, "QE report", quote.qe_report, quote.qe_signature)?;

        // 4. The attestation key belongs to the QE.
        let mut bound = Vec::with_capacity(64 + quote.qe_auth_data.len());
        bound.extend_from_slice(quote.attestation_key);
        bound.extend_from_slice(quote.qe_auth_data);
        let hash = legalis_crypto::hash::sha256(&bound);
        let qe_report_data = field(quote.qe_report, 320, 64);
        if qe_report_data.get(..32) != Some(hash.as_ref())
            || qe_report_data
                .get(32..)
                .is_none_or(|rest| rest.iter().any(|b| *b != 0))
        {
            return Err(VerifierError::Crypto(
                "the QE report does not bind the attestation key".to_string(),
            ));
        }

        // 5. Header and report body signed by the attestation key.
        let mut point = Vec::with_capacity(65);
        point.push(0x04);
        point.extend_from_slice(quote.attestation_key);
        let attestation_key = ExternalPublicKey::ec_from_sec1(ExternalKeyType::EcP256, &point)
            .map_err(|e| VerifierError::Crypto(format!("attestation key: {e}")))?;
        verify_p256(
            &attestation_key,
            "ISV report",
            quote.signed,
            quote.isv_signature,
        )?;

        // 6. Policy.
        if let (Some(expected), Some(id)) = (self.qe_mr_signer, self.qe_isv_prod_id)
            && (field(quote.qe_report, 128, 32) != expected || le_u16(quote.qe_report, 256) != id)
        {
            return Err(VerifierError::Crypto(
                "the quoting enclave's identity is not the expected one".to_string(),
            ));
        }
        let body = quote.body;
        let debug = le_u64(body, 48) & ATTRIBUTE_FLAG_DEBUG != 0;
        if debug && !self.allow_debug {
            return Err(VerifierError::Crypto(
                "the quote is from a debug enclave".to_string(),
            ));
        }
        let mr_enclave = field(body, 64, 32);
        let mr_signer = field(body, 128, 32);
        if self.mr_enclave.is_some_and(|m| m != mr_enclave) {
            return Err(VerifierError::Crypto(
                "MRENCLAVE is not the expected one".to_string(),
            ));
        }
        if self.mr_signer.is_some_and(|m| m != mr_signer) {
            return Err(VerifierError::Crypto(
                "MRSIGNER is not the expected one".to_string(),
            ));
        }
        let isv_prod_id = le_u16(body, 256);
        let isv_svn = le_u16(body, 258);
        if self.isv_prod_id.is_some_and(|id| id != isv_prod_id) {
            return Err(VerifierError::Crypto(
                "ISVPRODID is not the expected one".to_string(),
            ));
        }
        if isv_svn < self.min_isv_svn {
            return Err(VerifierError::Crypto(format!(
                "ISVSVN {isv_svn} is below the minimum {}",
                self.min_isv_svn
            )));
        }
        let report_data = field(body, 320, REPORT_DATA_LEN);
        if report_data != expected_report_data {
            return Err(VerifierError::Crypto(
                "the report data is not the expected value".to_string(),
            ));
        }

        // 7. TCB.
        let tcb = match &self.collateral {
            None => TcbEvaluation::NotEvaluated,
            Some(collateral) => {
                let tcb = collateral.evaluate(&self.chain, pck, quote.qe_report)?;
                let accepted = match tcb.status {
                    SgxTcbStatus::UpToDate => true,
                    SgxTcbStatus::Revoked => false,
                    status => self.accepted.contains(&status),
                };
                let tcb = TcbEvaluation::Sgx(tcb);
                if !accepted {
                    return Err(VerifierError::Crypto(format!(
                        "the platform is not accepted: {tcb}"
                    )));
                }
                tcb
            }
        };
        Ok(AttestationReport {
            kind: TeeKind::SgxDcap,
            measurement: mr_enclave.to_vec(),
            signer_measurement: Some(mr_signer.to_vec()),
            report_data: report_data.to_vec(),
            product_id: Some(isv_prod_id),
            security_version: u32::from(isv_svn),
            debug,
            chain: chain.subjects,
            revocation: chain.revocation,
            tcb,
        })
    }
}
