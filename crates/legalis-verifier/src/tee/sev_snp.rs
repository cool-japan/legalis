//! AMD SEV-SNP attestation reports signed with a VCEK.
//!
//! The layout follows the *SEV Secure Nested Paging Firmware ABI
//! Specification* (AMD publication 56860), table "ATTESTATION_REPORT
//! Structure", and the signature format of its table "ECDSA P-384 with
//! SHA-384 Signature Format":
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0x000 | 4 | VERSION (2 to 5 accepted) |
//! | 0x004 | 4 | GUEST_SVN |
//! | 0x008 | 8 | POLICY (bit 19 = DEBUG) |
//! | 0x030 | 4 | VMPL |
//! | 0x034 | 4 | SIGNATURE_ALGO (1 = ECDSA P-384 with SHA-384) |
//! | 0x048 | 4 | key information (bits 4:2 SIGNING_KEY: 0 = VCEK, 1 = VLEK, 7 = none) |
//! | 0x050 | 64 | REPORT_DATA |
//! | 0x090 | 48 | MEASUREMENT |
//! | 0x180 | 8 | REPORTED_TCB |
//! | 0x1A0 | 64 | CHIP_ID (zero when masked by the host) |
//! | 0x2A0 | 512 | SIGNATURE: R (72 bytes, little-endian, zero-extended), S (72), reserved |
//!
//! The signature covers bytes 0x000 to 0x29F. The report is exactly 0x4A0
//! (1184) bytes.
//!
//! # Checks, in order
//!
//! 1. Exact size, a known version, signature algorithm 1, signed by a
//!    VCEK, the unused high bytes of R and S zero.
//! 2. The caller-supplied VCEK certificate (from AMD's key distribution
//!    service for this chip and TCB) validates with its intermediates (the
//!    ASK) to a pinned anchor (the AMD ARK, configured by the caller) at the
//!    clock's time under the caller's revocation policy; it is a P-384 key.
//! 3. The report is signed by the VCEK key.
//! 4. Policy: MEASUREMENT equal to the expected value (required), VMPL as
//!    configured, GUEST_SVN at least the minimum, no DEBUG guest unless
//!    allowed, the report data equal to the expected value.
//! 5. The VCEK certificate's extensions (AMD publication 57230) name this
//!    report's CHIP_ID and REPORTED_TCB, and the TCB reaches the minimum of
//!    [`SevSnpVerifier::min_tcb`]. A report with a masked CHIP_ID is
//!    refused.
//!
//! AMD publishes no signed list of outdated TCB versions, so without a
//! minimum any TCB of the chip is accepted, and the report says so
//! ([`SnpTcb::minimum`](super::SnpTcb::minimum)). VLEK-signed reports are
//! [`VerifierError::Unsupported`].
//!
//! The ASK that AMD publishes for Milan, Genoa and Turin encodes its key
//! usage with one unused bit too few (`03 02 01 04`), which is not DER;
//! `legalis-net` accepts that one deviation in a key usage. Every step is
//! tested with a report, VCEK and ASK of a real Milan processor.

use std::fmt;
use std::sync::Arc;

use legalis_core::clock::Clock;
use legalis_crypto::external::{
    EcdsaEncoding, ExternalDigest, ExternalKeyType, ExternalPublicKey, ExternalScheme,
};
use legalis_net::x509::{Certificate, PathValidator, RevocationPolicy};

use super::chain::{ChainPolicy, field, key_policy, le_u32, le_u64};
use super::vcek;
use super::{
    AttestationReport, AttestationVerifier, REPORT_DATA_LEN, SnpTcbVersion, TcbEvaluation, TeeKind,
};
use crate::error::VerifierError;

/// The size of an SEV-SNP attestation report.
pub const REPORT_LEN: usize = 0x4A0;

const SIGNED_LEN: usize = 0x2A0;
const POLICY_DEBUG: u64 = 1 << 19;
const COMPONENT_LEN: usize = 72;
const P384_LEN: usize = 48;

/// Verifies AMD SEV-SNP attestation reports (see the [module
/// documentation](self)).
pub struct SevSnpVerifier {
    chain: ChainPolicy,
    vcek: Option<(Certificate, Vec<Certificate>)>,
    measurement: Option<[u8; 48]>,
    vmpl: Option<u32>,
    min_guest_svn: u32,
    allow_debug: bool,
    min_tcb: Option<SnpTcbVersion>,
}

impl fmt::Debug for SevSnpVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SevSnpVerifier")
            .field("chain", &self.chain)
            .field(
                "vcek",
                &self.vcek.as_ref().map(|(c, _)| c.subject().to_string()),
            )
            .field(
                "measurement",
                &self
                    .measurement
                    .map(|m| legalis_crypto::encoding::hex_encode(&m)),
            )
            .field("vmpl", &self.vmpl)
            .field("min_guest_svn", &self.min_guest_svn)
            .field("allow_debug", &self.allow_debug)
            .field("min_tcb", &self.min_tcb)
            .finish_non_exhaustive()
    }
}

impl SevSnpVerifier {
    /// A verifier that validates VCEK certificates with `validator` (whose
    /// trust anchor is the pinned AMD ARK and whose CRLs are AMD's CRLs the
    /// caller trusts) under `revocation`, at `clock`'s time. Add the VCEK
    /// chain and the expected measurement before use.
    #[must_use]
    pub fn new(
        validator: PathValidator,
        revocation: RevocationPolicy,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            chain: ChainPolicy::new(validator, revocation, clock),
            vcek: None,
            measurement: None,
            vmpl: None,
            min_guest_svn: 0,
            allow_debug: false,
            min_tcb: None,
        }
    }

    /// Requires every part of the platform's TCB to be at least that of
    /// `minimum` (the versions of AMD's security bulletins the caller
    /// relies on).
    #[must_use]
    pub fn min_tcb(mut self, minimum: SnpTcbVersion) -> Self {
        self.min_tcb = Some(minimum);
        self
    }

    /// The VCEK certificate of the reporting chip and its intermediates
    /// (the ASK).
    #[must_use]
    pub fn with_vcek(mut self, vcek: Certificate, intermediates: Vec<Certificate>) -> Self {
        self.vcek = Some((vcek, intermediates));
        self
    }

    /// Requires this launch MEASUREMENT.
    #[must_use]
    pub fn expect_measurement(mut self, measurement: [u8; 48]) -> Self {
        self.measurement = Some(measurement);
        self
    }

    /// Requires this VMPL.
    #[must_use]
    pub fn expect_vmpl(mut self, vmpl: u32) -> Self {
        self.vmpl = Some(vmpl);
        self
    }

    /// Requires GUEST_SVN to be at least `svn`.
    #[must_use]
    pub fn min_guest_svn(mut self, svn: u32) -> Self {
        self.min_guest_svn = svn;
        self
    }

    /// Accepts debug guests (whose memory the host can read). Only for
    /// development.
    #[must_use]
    pub fn allow_debug_guests(mut self) -> Self {
        self.allow_debug = true;
        self
    }
}

/// The fixed `r ‖ s` (big-endian, 48 bytes each) of the report signature.
pub(super) fn signature(report: &[u8]) -> Result<Vec<u8>, VerifierError> {
    let mut out = Vec::with_capacity(2 * P384_LEN);
    for index in 0..2 {
        let component = field(report, SIGNED_LEN + index * COMPONENT_LEN, COMPONENT_LEN);
        if component.len() != COMPONENT_LEN || component[P384_LEN..].iter().any(|b| *b != 0) {
            return Err(VerifierError::invalid_input(
                "SEV-SNP signature component wider than P-384",
            ));
        }
        out.extend(component[..P384_LEN].iter().rev());
    }
    Ok(out)
}

/// Verifies the report signature `signature` with the VCEK key.
pub(super) fn verify_signature(
    key: &ExternalPublicKey,
    report: &[u8],
    signature: &[u8],
) -> Result<(), VerifierError> {
    key.verify(
        &key_policy(),
        &ExternalScheme::ecdsa(ExternalDigest::Sha384, EcdsaEncoding::Fixed),
        field(report, 0, SIGNED_LEN),
        signature,
    )
    .map_err(|e| VerifierError::Crypto(format!("SEV-SNP report signature: {e}")))
}

impl AttestationVerifier for SevSnpVerifier {
    fn kind(&self) -> TeeKind {
        TeeKind::SevSnp
    }

    fn verify(
        &self,
        evidence: &[u8],
        expected_report_data: &[u8; REPORT_DATA_LEN],
    ) -> Result<AttestationReport, VerifierError> {
        let expected_measurement = self.measurement.ok_or_else(|| {
            VerifierError::not_configured("an expected MEASUREMENT for SEV-SNP reports")
        })?;
        let (certificate, intermediates) = self.vcek.as_ref().ok_or_else(|| {
            VerifierError::not_configured("the VCEK certificate of the reporting chip")
        })?;
        let report = evidence;
        if report.len() != REPORT_LEN {
            return Err(VerifierError::invalid_input(format!(
                "an SEV-SNP report is {REPORT_LEN} bytes, found {}",
                report.len()
            )));
        }
        let version = le_u32(report, 0x00);
        if !(2..=5).contains(&version) {
            return Err(VerifierError::unsupported(format!(
                "SEV-SNP report version {version}"
            )));
        }
        let algorithm = le_u32(report, 0x34);
        if algorithm != 1 {
            return Err(VerifierError::unsupported(format!(
                "SEV-SNP signature algorithm {algorithm} (only 1, ECDSA P-384 with SHA-384)"
            )));
        }
        match (le_u32(report, 0x48) >> 2) & 0x7 {
            0 => {}
            1 => {
                return Err(VerifierError::unsupported(
                    "SEV-SNP reports signed with a VLEK",
                ));
            }
            other => {
                return Err(VerifierError::Crypto(format!(
                    "the SEV-SNP report is not signed by a VCEK (signing key {other})"
                )));
            }
        }
        let signature = signature(report)?;

        let chain =
            self.chain
                .validate("VCEK", certificate, intermediates, ExternalKeyType::EcP384)?;
        verify_signature(&chain.key, report, &signature)?;

        let debug = le_u64(report, 0x08) & POLICY_DEBUG != 0;
        if debug && !self.allow_debug {
            return Err(VerifierError::Crypto(
                "the report is from a debug guest".to_string(),
            ));
        }
        let measurement = field(report, 0x90, 48);
        if measurement != expected_measurement {
            return Err(VerifierError::Crypto(
                "MEASUREMENT is not the expected one".to_string(),
            ));
        }
        let vmpl = le_u32(report, 0x30);
        if self.vmpl.is_some_and(|v| v != vmpl) {
            return Err(VerifierError::Crypto(format!(
                "VMPL {vmpl} is not the expected one"
            )));
        }
        let guest_svn = le_u32(report, 0x04);
        if guest_svn < self.min_guest_svn {
            return Err(VerifierError::Crypto(format!(
                "GUEST_SVN {guest_svn} is below the minimum {}",
                self.min_guest_svn
            )));
        }
        let report_data = field(report, 0x50, REPORT_DATA_LEN);
        if report_data != expected_report_data {
            return Err(VerifierError::Crypto(
                "the report data is not the expected value".to_string(),
            ));
        }
        let tcb = vcek::bind(certificate, report, self.min_tcb)?;
        Ok(AttestationReport {
            kind: TeeKind::SevSnp,
            measurement: measurement.to_vec(),
            signer_measurement: None,
            report_data: report_data.to_vec(),
            product_id: None,
            security_version: guest_svn,
            debug,
            chain: chain.subjects,
            revocation: chain.revocation,
            tcb: TcbEvaluation::SevSnp(tcb),
        })
    }
}
