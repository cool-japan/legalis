//! The time-stamp verifier's view of an X.509 certificate: the shared
//! [`crate::x509::Certificate`] (strict parsing, typed extensions, public
//! key), plus the issuer `Name` and serial number as they appear in the
//! DER, which `SignerInfo` and ESS attributes compare against.

use crate::x509;

use super::error::TsaError;

/// A parsed certificate, with views into its DER encoding.
#[derive(Debug, Clone)]
pub(crate) struct Certificate<'a> {
    pub(crate) der: &'a [u8],
    /// The issuer `Name`, whole element.
    pub(crate) issuer: &'a [u8],
    /// The serial number INTEGER contents.
    pub(crate) serial: &'a [u8],
    pub(crate) parsed: x509::Certificate,
}

impl<'a> Certificate<'a> {
    pub(crate) fn parse(der: &'a [u8]) -> Result<Self, TsaError> {
        let parsed = x509::Certificate::parse(der)
            .map_err(|e| TsaError::malformed(format!("certificate: {e}")))?;
        let (issuer_range, serial_range) = parsed.issuer_and_serial_ranges();
        let slice = |range: std::ops::Range<usize>| {
            der.get(range)
                .ok_or_else(|| TsaError::malformed("certificate: inconsistent field offsets"))
        };
        Ok(Self {
            der,
            issuer: slice(issuer_range)?,
            serial: slice(serial_range)?,
            parsed,
        })
    }

    /// The subject key identifier, if the extension is present.
    pub(crate) fn subject_key_id(&self) -> Option<&[u8]> {
        self.parsed.subject_key_identifier()
    }

    /// RFC 3161 section 2.3: "The corresponding certificate MUST contain
    /// only one instance of the extended key usage field extension ...
    /// with KeyPurposeID having value id-kp-timeStamping. This extension
    /// MUST be critical."
    pub(crate) fn check_time_stamping_purpose(&self) -> Result<(), TsaError> {
        let purpose = |reason: &str| TsaError::CertificatePurpose {
            reason: reason.to_string(),
        };
        let critical = self
            .parsed
            .extensions()
            .iter()
            .find(|e| e.oid_bytes() == x509::oids::EXT_EXTENDED_KEY_USAGE)
            .map(x509::Extension::is_critical)
            .ok_or_else(|| purpose("no extended key usage extension"))?;
        if !critical {
            return Err(purpose("the extended key usage extension is not critical"));
        }
        let purposes = self
            .parsed
            .extended_key_usage()
            .ok_or_else(|| purpose("malformed extended key usage"))?;
        match purposes {
            [x509::KeyPurpose::TimeStamping] => Ok(()),
            [] => Err(purpose("empty extended key usage")),
            list if list.contains(&x509::KeyPurpose::TimeStamping) => Err(purpose(
                "the extended key usage has purposes besides id-kp-timeStamping",
            )),
            _ => Err(purpose("id-kp-timeStamping is not among the key purposes")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage() {
        assert!(Certificate::parse(&[]).is_err());
        assert!(Certificate::parse(&[0x30, 0x00]).is_err());
        assert!(Certificate::parse(&[0x30, 0x03, 0x30, 0x01, 0x00]).is_err());
    }
}
