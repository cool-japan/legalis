//! What was established about the version of a platform's trusted computing
//! base (TCB).

use std::fmt;

use super::CertificateRevocation;

/// What was established about the platform's TCB.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TcbEvaluation {
    /// Nothing: the caller accepted SGX quotes without Intel's collateral
    /// (`SgxDcapVerifier::accept_unevaluated_tcb`). Whether the platform's
    /// microcode and quoting enclave are up to date is unknown.
    NotEvaluated,
    /// The platform and its quoting enclave were compared with Intel's
    /// signed TCB info and QE identity.
    Sgx(SgxTcb),
    /// The report's chip and TCB version are those the VCEK certificate was
    /// issued for.
    SevSnp(SnpTcb),
}

impl fmt::Display for TcbEvaluation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEvaluated => write!(f, "TCB not evaluated"),
            Self::Sgx(tcb) => {
                write!(
                    f,
                    "TCB status {} by Intel's collateral (platform {}, quoting enclave {})",
                    tcb.status, tcb.platform_status, tcb.qe_status
                )?;
                if !tcb.advisories.is_empty() {
                    write!(f, ", advisories {}", tcb.advisories.join(" "))?;
                }
                Ok(())
            }
            Self::SevSnp(tcb) => {
                write!(
                    f,
                    "TCB {} bound to the chip's VCEK certificate, ",
                    tcb.reported
                )?;
                match tcb.minimum {
                    Some(minimum) => write!(f, "at least the required {minimum}"),
                    None => write!(f, "no minimum TCB required"),
                }
            }
        }
    }
}

/// A TCB status of Intel's collateral, from best to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "tee-attestation", derive(serde::Deserialize))]
#[non_exhaustive]
pub enum SgxTcbStatus {
    /// Up to date.
    UpToDate,
    /// Up to date, but the enclave needs software mitigations.
    SWHardeningNeeded,
    /// The platform needs another configuration.
    ConfigurationNeeded,
    /// Both of the above.
    ConfigurationAndSWHardeningNeeded,
    /// Security updates are missing.
    OutOfDate,
    /// Security updates are missing and the configuration needs a change.
    OutOfDateConfigurationNeeded,
    /// The TCB level is revoked; never accepted.
    Revoked,
}

impl fmt::Display for SgxTcbStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// The evaluation of an SGX platform.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SgxTcb {
    /// The status of platform and quoting enclave together.
    pub status: SgxTcbStatus,
    /// The status of the platform's TCB level.
    pub platform_status: SgxTcbStatus,
    /// The status of the quoting enclave.
    pub qe_status: SgxTcbStatus,
    /// The date of the platform's TCB level, as Intel writes it.
    pub tcb_date: String,
    /// Intel's advisories for the two levels, sorted.
    pub advisories: Vec<String>,
    /// The lower `tcbEvaluationDataNumber` of the two documents.
    pub evaluation_data_number: u32,
    /// The revocation status of the certificates that signed the TCB info
    /// and the QE identity.
    pub signer_revocation: Vec<CertificateRevocation>,
}

/// The TCB of an SEV-SNP platform. AMD publishes no signed judgement of TCB
/// versions; what is out of date is the relying party's decision
/// (`SevSnpVerifier::min_tcb`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnpTcb {
    /// The report's REPORTED_TCB, equal to the TCB of the VCEK certificate.
    pub reported: SnpTcbVersion,
    /// The minimum the caller required, which `reported` reaches.
    pub minimum: Option<SnpTcbVersion>,
    /// The chip id of report and certificate (64 bytes, on Turin 8).
    pub chip_id: Vec<u8>,
    /// The certificate's product name, such as `Milan-B0`.
    pub product: String,
}

/// An SEV-SNP TCB_VERSION: the security patch levels of the firmware parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SnpTcbVersion {
    /// FMC firmware; only Turin has it.
    pub fmc: Option<u8>,
    /// The PSP boot loader.
    pub boot_loader: u8,
    /// The PSP operating system.
    pub tee: u8,
    /// The SNP firmware.
    pub snp: u8,
    /// The microcode.
    pub microcode: u8,
}

impl SnpTcbVersion {
    /// The TCB of a Milan, Genoa or Siena processor.
    #[must_use]
    pub fn milan_genoa(boot_loader: u8, tee: u8, snp: u8, microcode: u8) -> Self {
        Self {
            fmc: None,
            boot_loader,
            tee,
            snp,
            microcode,
        }
    }

    /// The TCB of a Turin processor.
    #[must_use]
    pub fn turin(fmc: u8, boot_loader: u8, tee: u8, snp: u8, microcode: u8) -> Self {
        Self {
            fmc: Some(fmc),
            ..Self::milan_genoa(boot_loader, tee, snp, microcode)
        }
    }

    /// The field as it is in a report (SNP ABI, tables 3 and 4), reserved
    /// bytes zero.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 8] {
        let Self {
            fmc,
            boot_loader,
            tee,
            snp,
            microcode,
        } = self;
        match fmc {
            None => [boot_loader, tee, 0, 0, 0, 0, snp, microcode],
            Some(fmc) => [fmc, boot_loader, tee, snp, 0, 0, 0, microcode],
        }
    }

    /// Whether every part is at least that of `minimum`; `false` for the
    /// TCB of another processor generation.
    #[must_use]
    pub fn is_at_least(self, minimum: Self) -> bool {
        self.fmc.is_some() == minimum.fmc.is_some()
            && self
                .to_bytes()
                .iter()
                .zip(minimum.to_bytes())
                .all(|(have, need)| *have >= need)
    }
}

impl fmt::Display for SnpTcbVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(fmc) = self.fmc {
            write!(f, "fmc {fmc} ")?;
        }
        write!(
            f,
            "boot loader {} tee {} snp {} microcode {}",
            self.boot_loader, self.tee, self.snp, self.microcode
        )
    }
}
