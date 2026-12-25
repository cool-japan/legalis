//! The chip and TCB a VCEK certificate was issued for: the extensions of
//! AMD publication 57230 (revision 1.05), section 3.1, tables 10 (Milan,
//! Genoa: structVersion 0) and 11 (Turin: structVersion 1).

use legalis_net::x509::Certificate;

use super::chain::field;
use super::der::{Der, IA5_STRING, OCTET_STRING};
use super::{SnpTcb, SnpTcbVersion};
use crate::error::VerifierError;

const PREFIX: &str = "1.3.6.1.4.1.3704.1.";
const WHAT: &str = "VCEK certificate extension";

struct Vcek {
    tcb: SnpTcbVersion,
    hw_id: Vec<u8>,
    product: String,
}

fn value<'a>(certificate: &'a Certificate, arc: &str) -> Result<&'a [u8], VerifierError> {
    let oid = format!("{PREFIX}{arc}");
    certificate
        .extensions()
        .iter()
        .find(|e| e.oid() == oid)
        .map(|e| e.value())
        .ok_or_else(|| {
            VerifierError::Crypto(format!(
                "the certificate is not a VCEK certificate: extension {oid} is missing"
            ))
        })
}

fn number(certificate: &Certificate, arc: &str) -> Result<u8, VerifierError> {
    let mut der = Der::new(WHAT, value(certificate, arc)?);
    let n = der.u8()?;
    der.finish()?;
    Ok(n)
}

fn parse(certificate: &Certificate) -> Result<Vcek, VerifierError> {
    let part = |arc| number(certificate, arc);
    let (blspl, teespl, snpspl, ucodespl) =
        (part("3.1")?, part("3.2")?, part("3.3")?, part("3.8")?);
    let (tcb, hw_id_len) = match part("1")? {
        0 => (
            SnpTcbVersion::milan_genoa(blspl, teespl, snpspl, ucodespl),
            64,
        ),
        1 => (
            SnpTcbVersion::turin(part("3.9")?, blspl, teespl, snpspl, ucodespl),
            8,
        ),
        other => {
            return Err(VerifierError::unsupported(format!(
                "VCEK certificate structure version {other}"
            )));
        }
    };
    let mut der = Der::new(WHAT, value(certificate, "2")?);
    let product = String::from_utf8_lossy(der.expect(IA5_STRING)?).into_owned();
    der.finish()?;
    // The specification says OCTET STRING; AMD's service writes the bare
    // bytes.
    let raw = value(certificate, "4")?;
    let hw_id = if raw.len() == hw_id_len {
        raw
    } else {
        let mut der = Der::new(WHAT, raw);
        let inner = der.expect(OCTET_STRING)?;
        der.finish()?;
        inner
    };
    if hw_id.len() != hw_id_len {
        return Err(VerifierError::invalid_input(format!(
            "{WHAT}: hwID of {} bytes, expected {hw_id_len}",
            hw_id.len()
        )));
    }
    Ok(Vcek {
        tcb,
        hw_id: hw_id.to_vec(),
        product,
    })
}

/// Requires that `certificate` was issued for the CHIP_ID and REPORTED_TCB
/// of `report` and that the TCB reaches `minimum`.
pub(super) fn bind(
    certificate: &Certificate,
    report: &[u8],
    minimum: Option<SnpTcbVersion>,
) -> Result<SnpTcb, VerifierError> {
    let vcek = parse(certificate)?;
    let chip_id = field(report, 0x1A0, 64);
    if chip_id.iter().all(|b| *b == 0) {
        return Err(VerifierError::Crypto(
            "the report's CHIP_ID is masked by the host, so it cannot be compared with the VCEK \
             certificate"
                .to_string(),
        ));
    }
    // A shorter hwID is followed by zeros in the report.
    let (id, rest) = chip_id.split_at(vcek.hw_id.len().min(chip_id.len()));
    if id != vcek.hw_id || rest.iter().any(|b| *b != 0) {
        return Err(VerifierError::Crypto(
            "the VCEK certificate is for another chip than the report's CHIP_ID".to_string(),
        ));
    }
    let reported = field(report, 0x180, 8);
    if reported != vcek.tcb.to_bytes() {
        return Err(VerifierError::Crypto(format!(
            "the report's REPORTED_TCB {} is not that of the VCEK certificate ({})",
            legalis_crypto::encoding::hex_encode(reported),
            vcek.tcb
        )));
    }
    if let Some(minimum) = minimum
        && !vcek.tcb.is_at_least(minimum)
    {
        return Err(VerifierError::Crypto(format!(
            "the platform's TCB ({}) is below the required minimum ({minimum})",
            vcek.tcb
        )));
    }
    Ok(SnpTcb {
        reported: vcek.tcb,
        minimum,
        chip_id: vcek.hw_id,
        product: vcek.product,
    })
}
