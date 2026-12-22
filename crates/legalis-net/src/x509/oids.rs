//! Object identifiers of X.509 (RFC 5280), CMS (RFC 5652), ESS (RFC 2634 /
//! RFC 5035), RSASSA-PSS (RFC 4055), EdDSA (RFC 8410) and ML-DSA
//! (RFC 9881 / RFC 9882), as DER contents octets. Every constant is checked
//! against its dotted form by the test at the end of this file.

/// rsaEncryption, 1.2.840.113549.1.1.1
pub(crate) const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// sha1WithRSAEncryption, 1.2.840.113549.1.1.5
pub(crate) const SHA1_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05];
/// md5WithRSAEncryption, 1.2.840.113549.1.1.4
pub(crate) const MD5_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x04];
/// id-RSASSA-PSS, 1.2.840.113549.1.1.10
pub(crate) const RSASSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
/// id-mgf1, 1.2.840.113549.1.1.8
pub(crate) const MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
/// sha256WithRSAEncryption, 1.2.840.113549.1.1.11
pub(crate) const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
/// sha384WithRSAEncryption, 1.2.840.113549.1.1.12
pub(crate) const SHA384_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
/// sha512WithRSAEncryption, 1.2.840.113549.1.1.13
pub(crate) const SHA512_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
/// id-ecPublicKey, 1.2.840.10045.2.1
pub(crate) const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// ecdsa-with-SHA1, 1.2.840.10045.4.1
pub(crate) const ECDSA_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x01];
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
/// id-Ed448, 1.3.101.113
pub(crate) const ED448: &[u8] = &[0x2b, 0x65, 0x71];
/// id-ml-dsa-44 (RFC 9881), 2.16.840.1.101.3.4.3.17
pub(crate) const ML_DSA_44: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x11];
/// id-ml-dsa-65 (RFC 9881), 2.16.840.1.101.3.4.3.18
pub(crate) const ML_DSA_65: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12];
/// id-ml-dsa-87 (RFC 9881), 2.16.840.1.101.3.4.3.19
pub(crate) const ML_DSA_87: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13];
/// id-sha1, 1.3.14.3.2.26
pub(crate) const SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
/// id-sha256, 2.16.840.1.101.3.4.2.1
pub(crate) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
/// id-sha384, 2.16.840.1.101.3.4.2.2
pub(crate) const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
/// id-sha512, 2.16.840.1.101.3.4.2.3
pub(crate) const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
/// id-shake256, 2.16.840.1.101.3.4.2.12
pub(crate) const SHAKE256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x0c];
/// id-ce-subjectKeyIdentifier, 2.5.29.14
pub(crate) const EXT_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 0x0e];
/// id-ce-keyUsage, 2.5.29.15
pub(crate) const EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
/// id-ce-subjectAltName, 2.5.29.17
pub(crate) const EXT_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
/// id-ce-issuerAltName, 2.5.29.18
pub(crate) const EXT_ISSUER_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x12];
/// id-ce-basicConstraints, 2.5.29.19
pub(crate) const EXT_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
/// id-ce-cRLNumber, 2.5.29.20
pub(crate) const EXT_CRL_NUMBER: &[u8] = &[0x55, 0x1d, 0x14];
/// id-ce-cRLReasons, 2.5.29.21
pub(crate) const EXT_CRL_REASON: &[u8] = &[0x55, 0x1d, 0x15];
/// id-ce-invalidityDate, 2.5.29.24
pub(crate) const EXT_INVALIDITY_DATE: &[u8] = &[0x55, 0x1d, 0x18];
/// id-ce-deltaCRLIndicator, 2.5.29.27
pub(crate) const EXT_DELTA_CRL_INDICATOR: &[u8] = &[0x55, 0x1d, 0x1b];
/// id-ce-issuingDistributionPoint, 2.5.29.28
pub(crate) const EXT_ISSUING_DISTRIBUTION_POINT: &[u8] = &[0x55, 0x1d, 0x1c];
/// id-ce-certificateIssuer, 2.5.29.29
pub(crate) const EXT_CERTIFICATE_ISSUER: &[u8] = &[0x55, 0x1d, 0x1d];
/// id-ce-nameConstraints, 2.5.29.30
pub(crate) const EXT_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
/// id-ce-cRLDistributionPoints, 2.5.29.31
pub(crate) const EXT_CRL_DISTRIBUTION_POINTS: &[u8] = &[0x55, 0x1d, 0x1f];
/// id-ce-certificatePolicies, 2.5.29.32
pub(crate) const EXT_CERTIFICATE_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
/// id-ce-policyMappings, 2.5.29.33
pub(crate) const EXT_POLICY_MAPPINGS: &[u8] = &[0x55, 0x1d, 0x21];
/// id-ce-authorityKeyIdentifier, 2.5.29.35
pub(crate) const EXT_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];
/// id-ce-policyConstraints, 2.5.29.36
pub(crate) const EXT_POLICY_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x24];
/// id-ce-extKeyUsage, 2.5.29.37
pub(crate) const EXT_EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
/// id-ce-freshestCRL, 2.5.29.46
pub(crate) const EXT_FRESHEST_CRL: &[u8] = &[0x55, 0x1d, 0x2e];
/// id-ce-inhibitAnyPolicy, 2.5.29.54
pub(crate) const EXT_INHIBIT_ANY_POLICY: &[u8] = &[0x55, 0x1d, 0x36];
/// id-pe-authorityInfoAccess, 1.3.6.1.5.5.7.1.1
pub(crate) const EXT_AUTHORITY_INFO_ACCESS: &[u8] =
    &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];
/// id-pe-subjectInfoAccess, 1.3.6.1.5.5.7.1.11
pub(crate) const EXT_SUBJECT_INFO_ACCESS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x0b];
/// anyPolicy, 2.5.29.32.0
pub(crate) const ANY_POLICY: &[u8] = &[0x55, 0x1d, 0x20, 0x00];
/// anyExtendedKeyUsage, 2.5.29.37.0
pub(crate) const ANY_EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25, 0x00];
/// id-kp-serverAuth, 1.3.6.1.5.5.7.3.1
pub(crate) const KP_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
/// id-kp-clientAuth, 1.3.6.1.5.5.7.3.2
pub(crate) const KP_CLIENT_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];
/// id-kp-codeSigning, 1.3.6.1.5.5.7.3.3
pub(crate) const KP_CODE_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
/// id-kp-emailProtection, 1.3.6.1.5.5.7.3.4
pub(crate) const KP_EMAIL_PROTECTION: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x04];
/// id-kp-timeStamping, 1.3.6.1.5.5.7.3.8
pub(crate) const KP_TIME_STAMPING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x08];
/// id-kp-OCSPSigning, 1.3.6.1.5.5.7.3.9
pub(crate) const KP_OCSP_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x09];
/// id-kp-documentSigning (RFC 9336), 1.3.6.1.5.5.7.3.36
pub(crate) const KP_DOCUMENT_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x24];
/// id-ad-ocsp, 1.3.6.1.5.5.7.48.1
pub(crate) const AD_OCSP: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];
/// id-ad-caIssuers, 1.3.6.1.5.5.7.48.2
pub(crate) const AD_CA_ISSUERS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];
/// id-qt-cps, 1.3.6.1.5.5.7.2.1
pub(crate) const QT_CPS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x02, 0x01];
/// id-at-commonName, 2.5.4.3
pub(crate) const AT_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// id-at-serialNumber, 2.5.4.5 (used by the test certificate issuer only)
#[cfg(any(test, feature = "test-util"))]
pub(crate) const AT_SERIAL_NUMBER: &[u8] = &[0x55, 0x04, 0x05];
/// id-at-countryName, 2.5.4.6
pub(crate) const AT_COUNTRY: &[u8] = &[0x55, 0x04, 0x06];
/// id-at-localityName, 2.5.4.7
pub(crate) const AT_LOCALITY: &[u8] = &[0x55, 0x04, 0x07];
/// id-at-stateOrProvinceName, 2.5.4.8
pub(crate) const AT_STATE: &[u8] = &[0x55, 0x04, 0x08];
/// id-at-streetAddress, 2.5.4.9
pub(crate) const AT_STREET: &[u8] = &[0x55, 0x04, 0x09];
/// id-at-organizationName, 2.5.4.10
pub(crate) const AT_ORGANIZATION: &[u8] = &[0x55, 0x04, 0x0a];
/// id-at-organizationalUnitName, 2.5.4.11
pub(crate) const AT_ORGANIZATIONAL_UNIT: &[u8] = &[0x55, 0x04, 0x0b];
/// domainComponent, 0.9.2342.19200300.100.1.25
pub(crate) const AT_DOMAIN_COMPONENT: &[u8] =
    &[0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x19];
/// userId, 0.9.2342.19200300.100.1.1
pub(crate) const AT_USER_ID: &[u8] = &[0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x01];
/// emailAddress (PKCS #9), 1.2.840.113549.1.9.1
pub(crate) const AT_EMAIL_ADDRESS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x01];
/// id-data, 1.2.840.113549.1.7.1
pub(crate) const DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
/// id-signedData, 1.2.840.113549.1.7.2
pub(crate) const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
/// id-contentType, 1.2.840.113549.1.9.3
pub(crate) const ATTR_CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
/// id-messageDigest, 1.2.840.113549.1.9.4
pub(crate) const ATTR_MESSAGE_DIGEST: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
/// id-signingTime, 1.2.840.113549.1.9.5
pub(crate) const ATTR_SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x05];
/// id-aa-signingCertificate, 1.2.840.113549.1.9.16.2.12
pub(crate) const ATTR_SIGNING_CERTIFICATE: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x0c,
];
/// id-aa-signingCertificateV2, 1.2.840.113549.1.9.16.2.47
pub(crate) const ATTR_SIGNING_CERTIFICATE_V2: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x2f,
];
/// id-aa-CMSAlgorithmProtection (RFC 6211), 1.2.840.113549.1.9.52
pub(crate) const ATTR_CMS_ALGORITHM_PROTECTION: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x34];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asn1::Oid;

    #[test]
    fn constants_match_their_dotted_form() {
        let table: &[(&[u8], &str)] = &[
            (RSA_ENCRYPTION, "1.2.840.113549.1.1.1"),
            (SHA1_WITH_RSA, "1.2.840.113549.1.1.5"),
            (MD5_WITH_RSA, "1.2.840.113549.1.1.4"),
            (RSASSA_PSS, "1.2.840.113549.1.1.10"),
            (MGF1, "1.2.840.113549.1.1.8"),
            (SHA256_WITH_RSA, "1.2.840.113549.1.1.11"),
            (SHA384_WITH_RSA, "1.2.840.113549.1.1.12"),
            (SHA512_WITH_RSA, "1.2.840.113549.1.1.13"),
            (EC_PUBLIC_KEY, "1.2.840.10045.2.1"),
            (ECDSA_SHA1, "1.2.840.10045.4.1"),
            (ECDSA_SHA256, "1.2.840.10045.4.3.2"),
            (ECDSA_SHA384, "1.2.840.10045.4.3.3"),
            (ECDSA_SHA512, "1.2.840.10045.4.3.4"),
            (CURVE_P256, "1.2.840.10045.3.1.7"),
            (CURVE_P384, "1.3.132.0.34"),
            (CURVE_P521, "1.3.132.0.35"),
            (ED25519, "1.3.101.112"),
            (ED448, "1.3.101.113"),
            (ML_DSA_44, "2.16.840.1.101.3.4.3.17"),
            (ML_DSA_65, "2.16.840.1.101.3.4.3.18"),
            (ML_DSA_87, "2.16.840.1.101.3.4.3.19"),
            (SHA1, "1.3.14.3.2.26"),
            (SHA256, "2.16.840.1.101.3.4.2.1"),
            (SHA384, "2.16.840.1.101.3.4.2.2"),
            (SHA512, "2.16.840.1.101.3.4.2.3"),
            (SHAKE256, "2.16.840.1.101.3.4.2.12"),
            (EXT_SUBJECT_KEY_ID, "2.5.29.14"),
            (EXT_KEY_USAGE, "2.5.29.15"),
            (EXT_SUBJECT_ALT_NAME, "2.5.29.17"),
            (EXT_ISSUER_ALT_NAME, "2.5.29.18"),
            (EXT_BASIC_CONSTRAINTS, "2.5.29.19"),
            (EXT_CRL_NUMBER, "2.5.29.20"),
            (EXT_CRL_REASON, "2.5.29.21"),
            (EXT_INVALIDITY_DATE, "2.5.29.24"),
            (EXT_DELTA_CRL_INDICATOR, "2.5.29.27"),
            (EXT_ISSUING_DISTRIBUTION_POINT, "2.5.29.28"),
            (EXT_CERTIFICATE_ISSUER, "2.5.29.29"),
            (EXT_NAME_CONSTRAINTS, "2.5.29.30"),
            (EXT_CRL_DISTRIBUTION_POINTS, "2.5.29.31"),
            (EXT_CERTIFICATE_POLICIES, "2.5.29.32"),
            (EXT_POLICY_MAPPINGS, "2.5.29.33"),
            (EXT_AUTHORITY_KEY_ID, "2.5.29.35"),
            (EXT_POLICY_CONSTRAINTS, "2.5.29.36"),
            (EXT_EXTENDED_KEY_USAGE, "2.5.29.37"),
            (EXT_FRESHEST_CRL, "2.5.29.46"),
            (EXT_INHIBIT_ANY_POLICY, "2.5.29.54"),
            (EXT_AUTHORITY_INFO_ACCESS, "1.3.6.1.5.5.7.1.1"),
            (EXT_SUBJECT_INFO_ACCESS, "1.3.6.1.5.5.7.1.11"),
            (ANY_POLICY, "2.5.29.32.0"),
            (ANY_EXTENDED_KEY_USAGE, "2.5.29.37.0"),
            (KP_SERVER_AUTH, "1.3.6.1.5.5.7.3.1"),
            (KP_CLIENT_AUTH, "1.3.6.1.5.5.7.3.2"),
            (KP_CODE_SIGNING, "1.3.6.1.5.5.7.3.3"),
            (KP_EMAIL_PROTECTION, "1.3.6.1.5.5.7.3.4"),
            (KP_TIME_STAMPING, "1.3.6.1.5.5.7.3.8"),
            (KP_OCSP_SIGNING, "1.3.6.1.5.5.7.3.9"),
            (KP_DOCUMENT_SIGNING, "1.3.6.1.5.5.7.3.36"),
            (AD_OCSP, "1.3.6.1.5.5.7.48.1"),
            (AD_CA_ISSUERS, "1.3.6.1.5.5.7.48.2"),
            (QT_CPS, "1.3.6.1.5.5.7.2.1"),
            (AT_COMMON_NAME, "2.5.4.3"),
            (AT_SERIAL_NUMBER, "2.5.4.5"),
            (AT_COUNTRY, "2.5.4.6"),
            (AT_LOCALITY, "2.5.4.7"),
            (AT_STATE, "2.5.4.8"),
            (AT_STREET, "2.5.4.9"),
            (AT_ORGANIZATION, "2.5.4.10"),
            (AT_ORGANIZATIONAL_UNIT, "2.5.4.11"),
            (AT_DOMAIN_COMPONENT, "0.9.2342.19200300.100.1.25"),
            (AT_USER_ID, "0.9.2342.19200300.100.1.1"),
            (AT_EMAIL_ADDRESS, "1.2.840.113549.1.9.1"),
            (DATA, "1.2.840.113549.1.7.1"),
            (SIGNED_DATA, "1.2.840.113549.1.7.2"),
            (ATTR_CONTENT_TYPE, "1.2.840.113549.1.9.3"),
            (ATTR_MESSAGE_DIGEST, "1.2.840.113549.1.9.4"),
            (ATTR_SIGNING_TIME, "1.2.840.113549.1.9.5"),
            (ATTR_SIGNING_CERTIFICATE, "1.2.840.113549.1.9.16.2.12"),
            (ATTR_SIGNING_CERTIFICATE_V2, "1.2.840.113549.1.9.16.2.47"),
            (ATTR_CMS_ALGORITHM_PROTECTION, "1.2.840.113549.1.9.52"),
        ];
        for (constant, dotted) in table {
            assert_eq!(
                Oid::parse(dotted).as_ref().map(Oid::content),
                Some(*constant),
                "{dotted}"
            );
        }
    }
}
