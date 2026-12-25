//! Verification inside a trusted execution environment (TEE), and remote
//! attestation of its result.
//!
//! # What this crate can and cannot do
//!
//! Running code inside an enclave (Intel SGX), a confidential VM (AMD
//! SEV-SNP) or a TrustZone world, and producing an attestation quote,
//! needs the hardware and its native drivers; a Pure Rust library cannot do
//! it. That part is the [`TeeBackend`] seam: an implementation that runs
//! inside the TEE (in another crate, with the vendor's tool chain) verifies
//! the statute there and returns the result with an attestation whose
//! report data binds it. Without one, [`UnavailableTee`] answers
//! [`VerifierError::Unsupported`].
//!
//! *Checking* an attestation, on the other hand, is pure data
//! verification, and this crate does it for real (feature
//! `tee-attestation`):
//!
//! * `sgx::SgxDcapVerifier`: Intel SGX ECDSA (DCAP) quotes, version 3,
//!   with the PCK certificate chain embedded in the quote;
//! * `sev_snp::SevSnpVerifier`: AMD SEV-SNP attestation reports, with the
//!   VCEK certificate chain supplied by the caller.
//!
//! Both validate the certificate chain to a trust anchor that the caller
//! pins (the Intel SGX Root CA, the AMD ARK) at the caller's validation
//! time under the caller's revocation policy, verify every signature of
//! the evidence, compare the measurements and the report data with the
//! expected values, and refuse debug enclaves unless the caller opted in.
//!
//! They also evaluate the platform's TCB and say what they established in
//! [`AttestationReport::tcb`]. For SGX, platform and quoting enclave are
//! compared with Intel's signed TCB info and QE identity
//! (`sgx_collateral`), which the caller supplies; anything but `UpToDate`
//! is refused unless the caller accepts the status. For SEV-SNP, chip id
//! and reported TCB must be those the VCEK certificate was issued for, and
//! reach the minimum the caller requires; AMD signs no judgement of which
//! versions are out of date. Other TEEs (TrustZone, Intel TDX, AMD
//! VLEK-signed reports) are [`VerifierError::Unsupported`].
//!
//! # Binding the verification result
//!
//! [`try_tee_verification`] asks the backend for a verification result and
//! evidence, and accepts the evidence only when its report data is
//! [`report_data_for`] the statute and that result: the first 32 bytes are
//! the [`evidence_digest`](crate::evidence::evidence_digest), the last 32
//! bytes are zero. An attestation of anything else says nothing about the
//! result and is refused.

#[cfg(feature = "tee-attestation")]
mod chain;
#[cfg(feature = "tee-attestation")]
mod der;
#[cfg(feature = "tee-attestation")]
pub mod sev_snp;
#[cfg(feature = "tee-attestation")]
pub mod sgx;
#[cfg(feature = "tee-attestation")]
pub mod sgx_collateral;
mod tcb;
#[cfg(feature = "tee-attestation")]
mod vcek;

pub use tcb::{SgxTcb, SgxTcbStatus, SnpTcb, SnpTcbVersion, TcbEvaluation};

#[cfg(all(test, feature = "tee-attestation"))]
mod tests;

use std::collections::HashMap;

use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};

use crate::checks::NOT_CHECKED_PREFIX;
use crate::error::VerifierError;
use crate::{TeeConfig, TeeVerificationResult, VerificationError, VerificationResult};

/// The length of the report data of an SGX report or an SEV-SNP report.
pub const REPORT_DATA_LEN: usize = 64;

/// The trusted execution environments whose evidence this crate can check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TeeKind {
    /// Intel SGX with ECDSA (DCAP) quotes.
    SgxDcap,
    /// AMD SEV-SNP attestation reports signed with a VCEK.
    SevSnp,
}

impl TeeKind {
    /// The name written into [`TeeConfig::tee_type`].
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::SgxDcap => "SGX",
            Self::SevSnp => "SEV-SNP",
        }
    }

    /// The kind named by a [`TeeConfig::tee_type`] (`SGX`, `SEV`,
    /// `SEV-SNP`, case-insensitive).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] for every other name (TrustZone, TDX,
    /// ...).
    pub fn from_name(name: &str) -> Result<Self, VerifierError> {
        let key: String = name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        match key.as_str() {
            "sgx" | "sgxdcap" | "intelsgx" => Ok(Self::SgxDcap),
            "sev" | "sevsnp" | "amdsevsnp" | "snp" => Ok(Self::SevSnp),
            _ => Err(VerifierError::unsupported(format!(
                "attestation evidence of the TEE {name:?} (supported: SGX DCAP quotes, \
                 SEV-SNP reports)"
            ))),
        }
    }
}

/// The revocation status of one certificate of the evidence's chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CertificateRevocation {
    /// The revocation policy did not check it; nothing is implied.
    NotChecked,
    /// No usable CRL was available (allowed by the revocation policy).
    Unavailable {
        /// Why.
        reason: String,
    },
    /// A current CRL of its issuer does not list it.
    Good,
    /// Revoked after the validation time for a reason that does not cast
    /// doubt on earlier use.
    RevokedAfterValidationTime,
}

/// What a verified attestation established.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttestationReport {
    /// The kind of evidence.
    pub kind: TeeKind,
    /// The code measurement: MRENCLAVE (32 bytes) or the SEV-SNP
    /// MEASUREMENT (48 bytes).
    pub measurement: Vec<u8>,
    /// The signer measurement: MRSIGNER for SGX, `None` for SEV-SNP.
    pub signer_measurement: Option<Vec<u8>>,
    /// The report data (it equalled the expected value).
    pub report_data: Vec<u8>,
    /// The product id (SGX ISVPRODID), `None` for SEV-SNP.
    pub product_id: Option<u16>,
    /// The security version (SGX ISVSVN, SEV-SNP GUEST_SVN).
    pub security_version: u32,
    /// Whether the evidence came from a debug enclave or guest (only when
    /// the verifier allowed debug).
    pub debug: bool,
    /// The subjects of the validated chain, from the signing certificate
    /// to the trust anchor.
    pub chain: Vec<String>,
    /// The revocation status of every certificate below the anchor, in the
    /// order of `chain` (one entry fewer than `chain`).
    pub revocation: Vec<CertificateRevocation>,
    /// What was established about the platform's TCB.
    pub tcb: TcbEvaluation,
}

/// A verifier of attestation evidence of one kind of TEE.
pub trait AttestationVerifier: Send + Sync {
    /// The kind of evidence it checks.
    fn kind(&self) -> TeeKind;

    /// Verifies `evidence` and requires its report data to equal
    /// `expected_report_data`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::NotConfigured`] when a trust anchor or an expected
    /// measurement is missing; [`VerifierError::Unsupported`] for a
    /// version or algorithm it cannot check; [`VerifierError::InvalidInput`]
    /// for malformed evidence; [`VerifierError::Crypto`] when a signature, a
    /// certificate path, a measurement or the report data does not match.
    fn verify(
        &self,
        evidence: &[u8],
        expected_report_data: &[u8; REPORT_DATA_LEN],
    ) -> Result<AttestationReport, VerifierError>;
}

/// What a [`TeeBackend`] returns: the verification result computed inside
/// the TEE and the evidence that binds it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EnclaveVerification {
    /// The verification result computed inside the TEE.
    pub result: VerificationResult,
    /// The attestation evidence (an SGX quote, an SEV-SNP report) whose
    /// report data is [`report_data_for`] the statute and `result`.
    pub evidence: Vec<u8>,
}

impl EnclaveVerification {
    /// Pairs a result with its evidence.
    #[must_use]
    pub fn new(result: VerificationResult, evidence: Vec<u8>) -> Self {
        Self { result, evidence }
    }
}

/// The seam to a trusted execution environment: verifies a statute inside
/// the TEE and returns the result with attestation evidence.
pub trait TeeBackend: Send + Sync {
    /// The kind of evidence it produces.
    fn kind(&self) -> TeeKind;

    /// Verifies `statute` inside the TEE.
    ///
    /// # Errors
    ///
    /// Whatever the TEE reports; [`VerifierError::Unsupported`] when no TEE
    /// is available.
    fn verify_in_enclave(&self, statute: &Statute) -> Result<EnclaveVerification, VerifierError>;
}

/// The backend of a process that runs in no TEE: every request is
/// [`VerifierError::Unsupported`].
#[derive(Debug, Clone, Copy)]
pub struct UnavailableTee {
    kind: TeeKind,
}

impl UnavailableTee {
    /// The (absent) TEE of the given kind.
    #[must_use]
    pub fn new(kind: TeeKind) -> Self {
        Self { kind }
    }
}

impl TeeBackend for UnavailableTee {
    fn kind(&self) -> TeeKind {
        self.kind
    }

    fn verify_in_enclave(&self, _statute: &Statute) -> Result<EnclaveVerification, VerifierError> {
        Err(VerifierError::unsupported(format!(
            "running inside a {} trusted execution environment (needs the hardware and a \
             TeeBackend built with the vendor's tool chain; this Pure Rust crate provides none)",
            self.kind.name()
        )))
    }
}

/// The report data that binds `result` for `statute`: the evidence digest
/// followed by 32 zero bytes.
///
/// # Errors
///
/// As [`crate::evidence::evidence_digest`].
pub fn report_data_for(
    statute: &Statute,
    result: &VerificationResult,
) -> Result<[u8; REPORT_DATA_LEN], VerifierError> {
    let digest = crate::evidence::evidence_digest(statute, result)?;
    let mut data = [0u8; REPORT_DATA_LEN];
    data[..32].copy_from_slice(digest.as_ref());
    Ok(data)
}

/// Verifies `statute` inside the TEE of `backend` and checks the evidence
/// with `verifier`: the evidence must verify and bind exactly the returned
/// result (see the [module documentation](self)).
///
/// # Errors
///
/// [`VerifierError::Unsupported`] when no TEE is available
/// ([`UnavailableTee`]); [`VerifierError::InvalidInput`] when backend and
/// verifier are for different TEEs; every error of the backend and of
/// [`AttestationVerifier::verify`] (including a result the evidence does
/// not bind).
pub fn try_tee_verification(
    statute: &Statute,
    backend: &dyn TeeBackend,
    verifier: &dyn AttestationVerifier,
    clock: &dyn Clock,
) -> Result<(TeeVerificationResult, AttestationReport), VerifierError> {
    if backend.kind() != verifier.kind() {
        return Err(VerifierError::invalid_input(format!(
            "the backend produces {} evidence, the verifier checks {}",
            backend.kind().name(),
            verifier.kind().name()
        )));
    }
    let enclave = backend.verify_in_enclave(statute)?;
    let expected = report_data_for(statute, &enclave.result)?;
    let report = verifier.verify(&enclave.evidence, &expected)?;
    let mut enclave_config = HashMap::new();
    enclave_config.insert(
        "measurement".to_string(),
        legalis_crypto::encoding::hex_encode(&report.measurement),
    );
    if let Some(signer) = &report.signer_measurement {
        enclave_config.insert(
            "signer_measurement".to_string(),
            legalis_crypto::encoding::hex_encode(signer),
        );
    }
    let attestation_proof = format!(
        "{} evidence verified: measurement {}, report data {}, chain to {:?}, {}",
        report.kind.name(),
        legalis_crypto::encoding::hex_encode(&report.measurement),
        legalis_crypto::encoding::hex_encode(&report.report_data[..32]),
        report.chain.last().map(String::as_str).unwrap_or(""),
        report.tcb,
    );
    let result = TeeVerificationResult {
        result: enclave.result,
        tee_config: TeeConfig {
            tee_type: report.kind.name().to_string(),
            attestation: enclave.evidence,
            enclave_config,
        },
        attestation_proof,
        timestamp: clock.now(),
    };
    Ok((result, report))
}

impl TeeConfig {
    /// A configuration for the TEE named `tee_type`, without attestation
    /// evidence (`attestation` is empty until a backend supplies it; 0.1.6
    /// filled it with random bytes).
    pub fn new(tee_type: impl Into<String>) -> Self {
        Self {
            tee_type: tee_type.into(),
            attestation: Vec::new(),
            enclave_config: HashMap::new(),
        }
    }

    /// Always `false`: an attestation can be verified only against pinned
    /// trust anchors and expected measurements, which this method does not
    /// have (0.1.6 accepted any non-empty bytes).
    #[deprecated(
        since = "0.1.7",
        note = "always false; use TeeConfig::verify_attestation_with with an AttestationVerifier"
    )]
    pub fn verify_attestation(&self) -> bool {
        false
    }

    /// Verifies `attestation` with `verifier` and requires the report data
    /// `expected_report_data`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] when `tee_type` names a TEE whose
    /// evidence cannot be checked; [`VerifierError::InvalidInput`] when it
    /// names another kind than the verifier's or the attestation is empty;
    /// as [`AttestationVerifier::verify`].
    pub fn verify_attestation_with(
        &self,
        verifier: &dyn AttestationVerifier,
        expected_report_data: &[u8; REPORT_DATA_LEN],
    ) -> Result<AttestationReport, VerifierError> {
        let kind = TeeKind::from_name(&self.tee_type)?;
        if kind != verifier.kind() {
            return Err(VerifierError::invalid_input(format!(
                "the configuration is for {}, the verifier checks {}",
                kind.name(),
                verifier.kind().name()
            )));
        }
        if self.attestation.is_empty() {
            return Err(VerifierError::invalid_input(
                "the configuration carries no attestation evidence",
            ));
        }
        verifier.verify(&self.attestation, expected_report_data)
    }
}

impl TeeVerificationResult {
    /// Pairs a result with a configuration, recording no attestation
    /// (`attestation_proof` is empty; 0.1.6 wrote a random
    /// `tee-attestation-<uuid>`). Results with verified attestations come
    /// from [`try_tee_verification`].
    pub fn new(result: VerificationResult, tee_config: TeeConfig) -> Self {
        Self {
            result,
            tee_config,
            attestation_proof: String::new(),
            timestamp: SystemClock.now(),
        }
    }

    /// Generates a report. It shows what was recorded; it does not verify
    /// the attestation (use [`TeeConfig::verify_attestation_with`]).
    pub fn report(&self) -> String {
        let attestation = if self.tee_config.attestation.is_empty() {
            "none".to_string()
        } else {
            format!("{} bytes", self.tee_config.attestation.len())
        };
        let summary = if self.attestation_proof.is_empty() {
            "none (not attested)"
        } else {
            self.attestation_proof.as_str()
        };
        format!(
            "TEE Verification Report\n\
             ======================\n\
             TEE Type: {}\n\
             Attestation Evidence: {}\n\
             Attestation: {}\n\
             Verification Passed: {}\n\
             Errors: {}\n\
             Warnings: {}\n\
             Timestamp: {}\n",
            self.tee_config.tee_type,
            attestation,
            summary,
            self.result.passed,
            self.result.errors.len(),
            self.result.warnings.len(),
            self.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
        )
    }
}

/// The result of the 0.1.6 entry point [`crate::tee_verification`]: the
/// verification was not carried out inside a TEE and nothing was attested,
/// so it fails with a "not checked" error.
pub(crate) fn not_attested(tee_config: TeeConfig) -> TeeVerificationResult {
    let message = format!(
        "{NOT_CHECKED_PREFIX}tee-attestation: no trusted execution environment is available \
         to this process (use tee::try_tee_verification with a TeeBackend)"
    );
    let result = VerificationResult::fail(vec![VerificationError::Ambiguity { message }]);
    TeeVerificationResult::new(result, tee_config)
}

#[cfg(test)]
mod seam_tests {
    use super::*;
    use legalis_core::clock::FixedClock;
    use legalis_core::{Effect, EffectType};

    struct NeverCalled;

    impl AttestationVerifier for NeverCalled {
        fn kind(&self) -> TeeKind {
            TeeKind::SgxDcap
        }

        fn verify(
            &self,
            _evidence: &[u8],
            _expected: &[u8; REPORT_DATA_LEN],
        ) -> Result<AttestationReport, VerifierError> {
            Err(VerifierError::invalid_input("must not be reached"))
        }
    }

    fn statute() -> Statute {
        Statute::new("s", "S", Effect::new(EffectType::Grant, "x"))
    }

    #[test]
    fn without_a_tee_verification_is_unsupported() -> Result<(), VerifierError> {
        let clock = FixedClock::from_unix_seconds(1_780_272_000)
            .ok_or_else(|| VerifierError::invalid_input("clock"))?;
        let err = try_tee_verification(
            &statute(),
            &UnavailableTee::new(TeeKind::SgxDcap),
            &NeverCalled,
            &clock,
        )
        .err();
        assert!(err.is_some_and(|e| e.is_unsupported()));
        let err = try_tee_verification(
            &statute(),
            &UnavailableTee::new(TeeKind::SevSnp),
            &NeverCalled,
            &clock,
        )
        .err();
        assert!(err.is_some_and(|e| matches!(e, VerifierError::InvalidInput { .. })));
        Ok(())
    }

    #[test]
    #[allow(deprecated)]
    fn old_entry_points_claim_nothing() {
        let config = TeeConfig::new("SGX");
        assert!(config.attestation.is_empty());
        assert!(!config.verify_attestation());
        let mut forged = TeeConfig::new("SGX");
        forged.attestation = vec![0xAB; 64];
        assert!(!forged.verify_attestation());
        let result = crate::tee_verification(&statute(), TeeConfig::new("SGX"));
        assert!(!result.result.passed);
        assert!(result.attestation_proof.is_empty());
        assert!(
            result
                .result
                .errors
                .iter()
                .any(|e| e.to_string().contains("not checked: tee-attestation"))
        );
        let report = result.report();
        assert!(report.contains("Attestation: none (not attested)"));
        assert!(report.contains("Verification Passed: false"));
    }

    #[test]
    fn names_of_unsupported_tees_are_refused() {
        assert_eq!(TeeKind::from_name("sgx").ok(), Some(TeeKind::SgxDcap));
        assert_eq!(TeeKind::from_name("SEV-SNP").ok(), Some(TeeKind::SevSnp));
        for name in ["TrustZone", "TDX", "Keystone", ""] {
            assert!(TeeKind::from_name(name).is_err_and(|e| e.is_unsupported()));
        }
        let config = TeeConfig {
            tee_type: "TrustZone".to_string(),
            attestation: vec![1],
            enclave_config: HashMap::new(),
        };
        assert!(
            config
                .verify_attestation_with(&NeverCalled, &[0; REPORT_DATA_LEN])
                .is_err_and(|e| e.is_unsupported())
        );
        let empty = TeeConfig::new("SGX");
        assert!(
            empty
                .verify_attestation_with(&NeverCalled, &[0; REPORT_DATA_LEN])
                .is_err()
        );
    }
}
