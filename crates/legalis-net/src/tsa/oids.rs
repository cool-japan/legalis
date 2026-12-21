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

/// id-sha1, 1.3.14.3.2.26
pub(crate) const SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
/// id-sha256, 2.16.840.1.101.3.4.2.1
pub(crate) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
/// id-sha384, 2.16.840.1.101.3.4.2.2
pub(crate) const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
/// id-sha512, 2.16.840.1.101.3.4.2.3
pub(crate) const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

/// rsaEncryption, 1.2.840.113549.1.1.1
pub(crate) const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// sha256WithRSAEncryption, 1.2.840.113549.1.1.11
pub(crate) const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
/// sha384WithRSAEncryption, 1.2.840.113549.1.1.12
pub(crate) const SHA384_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
/// sha512WithRSAEncryption, 1.2.840.113549.1.1.13
pub(crate) const SHA512_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
/// id-ecPublicKey, 1.2.840.10045.2.1
pub(crate) const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// ecdsa-with-SHA256, 1.2.840.10045.4.3.2
pub(crate) const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
/// ecdsa-with-SHA384, 1.2.840.10045.4.3.3
pub(crate) const ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
/// ecdsa-with-SHA512, 1.2.840.10045.4.3.4
pub(crate) const ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
/// prime256v1, 1.2.840.10045.3.1.7
pub(crate) const CURVE_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
/// secp384r1, 1.3.132.0.34
pub(crate) const CURVE_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
/// secp521r1, 1.3.132.0.35
pub(crate) const CURVE_P521: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];
/// id-Ed25519, 1.3.101.112
pub(crate) const ED25519: &[u8] = &[0x2b, 0x65, 0x70];

/// id-ce-subjectKeyIdentifier, 2.5.29.14
pub(crate) const EXT_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 0x0e];
/// id-ce-extKeyUsage, 2.5.29.37
pub(crate) const EXT_EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
/// id-kp-timeStamping, 1.3.6.1.5.5.7.3.8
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
            (SHA1, &[1, 3, 14, 3, 2, 26]),
            (SHA256, &[2, 16, 840, 1, 101, 3, 4, 2, 1]),
            (SHA384, &[2, 16, 840, 1, 101, 3, 4, 2, 2]),
            (SHA512, &[2, 16, 840, 1, 101, 3, 4, 2, 3]),
            (RSA_ENCRYPTION, &[1, 2, 840, 113_549, 1, 1, 1]),
            (SHA256_WITH_RSA, &[1, 2, 840, 113_549, 1, 1, 11]),
            (SHA384_WITH_RSA, &[1, 2, 840, 113_549, 1, 1, 12]),
            (SHA512_WITH_RSA, &[1, 2, 840, 113_549, 1, 1, 13]),
            (EC_PUBLIC_KEY, &[1, 2, 840, 10_045, 2, 1]),
            (ECDSA_SHA256, &[1, 2, 840, 10_045, 4, 3, 2]),
            (ECDSA_SHA384, &[1, 2, 840, 10_045, 4, 3, 3]),
            (ECDSA_SHA512, &[1, 2, 840, 10_045, 4, 3, 4]),
            (CURVE_P256, &[1, 2, 840, 10_045, 3, 1, 7]),
            (CURVE_P384, &[1, 3, 132, 0, 34]),
            (CURVE_P521, &[1, 3, 132, 0, 35]),
            (ED25519, &[1, 3, 101, 112]),
            (EXT_SUBJECT_KEY_ID, &[2, 5, 29, 14]),
            (EXT_EXTENDED_KEY_USAGE, &[2, 5, 29, 37]),
            (KP_TIME_STAMPING, &[1, 3, 6, 1, 5, 5, 7, 3, 8]),
        ];
        for (constant, arcs) in table {
            assert_eq!(oid_from_arcs(arcs).as_deref(), Some(*constant), "{arcs:?}");
        }
    }
}
