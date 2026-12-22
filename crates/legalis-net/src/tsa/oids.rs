//! Object identifiers used by RFC 3161, CMS (RFC 5652), ESS (RFC 2634 /
//! RFC 5035) and X.509, as DER contents octets.

/// id-signedData, 1.2.840.113549.1.7.2
pub(crate) const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
/// id-ct-TSTInfo, 1.2.840.113549.1.9.16.1.4
pub(crate) const CT_TST_INFO: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04,
];
/// id-contentType, 1.2.840.113549.1.9.3
pub(crate) const ATTR_CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
/// id-messageDigest, 1.2.840.113549.1.9.4
pub(crate) const ATTR_MESSAGE_DIGEST: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
/// id-aa-signingCertificate, 1.2.840.113549.1.9.16.2.12
pub(crate) const ATTR_SIGNING_CERTIFICATE: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x0c,
];
/// id-aa-signingCertificateV2, 1.2.840.113549.1.9.16.2.47
pub(crate) const ATTR_SIGNING_CERTIFICATE_V2: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x2f,
];

/// id-sha256, 2.16.840.1.101.3.4.2.1
#[cfg(any(test, feature = "test-util"))]
pub(crate) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
/// id-sha512, 2.16.840.1.101.3.4.2.3
#[cfg(any(test, feature = "test-util"))]
pub(crate) const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

/// sha256WithRSAEncryption, 1.2.840.113549.1.1.11
#[cfg(any(test, feature = "test-util"))]
pub(crate) const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
/// ecdsa-with-SHA256, 1.2.840.10045.4.3.2
#[cfg(any(test, feature = "test-util"))]
pub(crate) const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
/// id-Ed25519, 1.3.101.112
#[cfg(any(test, feature = "test-util"))]
pub(crate) const ED25519: &[u8] = &[0x2b, 0x65, 0x70];

/// id-kp-timeStamping, 1.3.6.1.5.5.7.3.8
#[cfg(any(test, feature = "test-util"))]
pub(crate) const KP_TIME_STAMPING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x08];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asn1::oid_from_arcs;

    #[test]
    fn constants_match_their_arcs() {
        let table: &[(&[u8], &[u64])] = &[
            (SIGNED_DATA, &[1, 2, 840, 113_549, 1, 7, 2]),
            (CT_TST_INFO, &[1, 2, 840, 113_549, 1, 9, 16, 1, 4]),
            (ATTR_CONTENT_TYPE, &[1, 2, 840, 113_549, 1, 9, 3]),
            (ATTR_MESSAGE_DIGEST, &[1, 2, 840, 113_549, 1, 9, 4]),
            (
                ATTR_SIGNING_CERTIFICATE,
                &[1, 2, 840, 113_549, 1, 9, 16, 2, 12],
            ),
            (
                ATTR_SIGNING_CERTIFICATE_V2,
                &[1, 2, 840, 113_549, 1, 9, 16, 2, 47],
            ),
            (SHA256, &[2, 16, 840, 1, 101, 3, 4, 2, 1]),
            (SHA512, &[2, 16, 840, 1, 101, 3, 4, 2, 3]),
            (SHA256_WITH_RSA, &[1, 2, 840, 113_549, 1, 1, 11]),
            (ECDSA_SHA256, &[1, 2, 840, 10_045, 4, 3, 2]),
            (ED25519, &[1, 3, 101, 112]),
            (KP_TIME_STAMPING, &[1, 3, 6, 1, 5, 5, 7, 3, 8]),
        ];
        for (constant, arcs) in table {
            assert_eq!(oid_from_arcs(arcs).as_deref(), Some(*constant), "{arcs:?}");
        }
    }
}
