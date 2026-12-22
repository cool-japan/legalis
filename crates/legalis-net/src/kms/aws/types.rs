//! Request and answer types of the AWS KMS client.

use std::collections::BTreeMap;
use std::fmt;
use std::time::SystemTime;

use legalis_crypto::aead::SymmetricKey;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalPublicKey};

use crate::kms::mldsa::MlDsaLevel;
use crate::kms::string_enum::string_enum;
use crate::x509::{PublicKeyAlgorithm, SubjectPublicKeyInfo};

string_enum! {
    /// The type of key material of a KMS key (`KeySpec`).
    pub enum AwsKeySpec {
        /// AES-256-GCM inside KMS (encryption and data keys).
        SymmetricDefault => "SYMMETRIC_DEFAULT",
        /// RSA 2048. Classical only.
        Rsa2048 => "RSA_2048",
        /// RSA 3072. Classical only.
        Rsa3072 => "RSA_3072",
        /// RSA 4096. Classical only.
        Rsa4096 => "RSA_4096",
        /// ECDSA on P-256. Classical only.
        EccNistP256 => "ECC_NIST_P256",
        /// ECDSA on P-384. Classical only.
        EccNistP384 => "ECC_NIST_P384",
        /// ML-DSA-44 (FIPS 204). Post-quantum.
        MlDsa44 => "ML_DSA_44",
        /// ML-DSA-65 (FIPS 204). Post-quantum.
        MlDsa65 => "ML_DSA_65",
        /// ML-DSA-87 (FIPS 204). Post-quantum.
        MlDsa87 => "ML_DSA_87",
    }
}

impl AwsKeySpec {
    /// The ML-DSA parameter set, for ML-DSA keys.
    pub fn ml_dsa_level(&self) -> Option<MlDsaLevel> {
        match self {
            Self::MlDsa44 => Some(MlDsaLevel::MlDsa44),
            Self::MlDsa65 => Some(MlDsaLevel::MlDsa65),
            Self::MlDsa87 => Some(MlDsaLevel::MlDsa87),
            _ => None,
        }
    }
}

string_enum! {
    /// What a KMS key may do (`KeyUsage`); a key has exactly one.
    pub enum AwsKeyUsage {
        /// Sign and verify.
        SignVerify => "SIGN_VERIFY",
        /// Encrypt and decrypt (and generate data keys, for symmetric keys).
        EncryptDecrypt => "ENCRYPT_DECRYPT",
    }
}

string_enum! {
    /// The lifecycle state of a KMS key (`KeyState`).
    pub enum AwsKeyState {
        /// Usable.
        Enabled => "Enabled",
        /// Disabled by its owner.
        Disabled => "Disabled",
        /// Scheduled for deletion.
        PendingDeletion => "PendingDeletion",
        /// Waiting for imported key material.
        PendingImport => "PendingImport",
        /// Its custom key store is disconnected.
        Unavailable => "Unavailable",
        /// Being created (multi-Region replicas).
        Creating => "Creating",
        /// Being updated (multi-Region keys).
        Updating => "Updating",
    }
}

/// A signing algorithm whose signatures this crate verifies locally before
/// handing them out. Algorithms the service offers but this crate cannot
/// verify (ECDSA with SHA-512, SM2, Ed25519, P-521, secp256k1) are not
/// offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AwsSigningAlgorithm {
    /// RSASSA-PSS, SHA-256, 32-byte salt. Classical only.
    RsassaPssSha256,
    /// RSASSA-PSS, SHA-384. Classical only.
    RsassaPssSha384,
    /// RSASSA-PSS, SHA-512. Classical only.
    RsassaPssSha512,
    /// RSASSA-PKCS1-v1_5, SHA-256. Classical only, for interoperability.
    RsassaPkcs1V15Sha256,
    /// RSASSA-PKCS1-v1_5, SHA-384. Classical only.
    RsassaPkcs1V15Sha384,
    /// RSASSA-PKCS1-v1_5, SHA-512. Classical only.
    RsassaPkcs1V15Sha512,
    /// ECDSA P-256 with SHA-256 (DER signature). Classical only.
    EcdsaSha256,
    /// ECDSA P-384 with SHA-384 (DER signature). Classical only.
    EcdsaSha384,
    /// Pure ML-DSA (FIPS 204, empty context), any parameter set.
    /// Post-quantum.
    MlDsaShake256,
}

impl AwsSigningAlgorithm {
    /// The service's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RsassaPssSha256 => "RSASSA_PSS_SHA_256",
            Self::RsassaPssSha384 => "RSASSA_PSS_SHA_384",
            Self::RsassaPssSha512 => "RSASSA_PSS_SHA_512",
            Self::RsassaPkcs1V15Sha256 => "RSASSA_PKCS1_V1_5_SHA_256",
            Self::RsassaPkcs1V15Sha384 => "RSASSA_PKCS1_V1_5_SHA_384",
            Self::RsassaPkcs1V15Sha512 => "RSASSA_PKCS1_V1_5_SHA_512",
            Self::EcdsaSha256 => "ECDSA_SHA_256",
            Self::EcdsaSha384 => "ECDSA_SHA_384",
            Self::MlDsaShake256 => "ML_DSA_SHAKE_256",
        }
    }

    /// The algorithm for the service's name, if this crate offers it.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.as_str() == text)
    }

    /// Every offered algorithm.
    pub const ALL: [Self; 9] = [
        Self::RsassaPssSha256,
        Self::RsassaPssSha384,
        Self::RsassaPssSha512,
        Self::RsassaPkcs1V15Sha256,
        Self::RsassaPkcs1V15Sha384,
        Self::RsassaPkcs1V15Sha512,
        Self::EcdsaSha256,
        Self::EcdsaSha384,
        Self::MlDsaShake256,
    ];

    /// The legalis-crypto classical algorithm (none for ML-DSA).
    pub fn classical(self) -> Option<ClassicalAlgorithm> {
        Some(match self {
            Self::RsassaPssSha256 => ClassicalAlgorithm::RsaPssSha256,
            Self::RsassaPssSha384 => ClassicalAlgorithm::RsaPssSha384,
            Self::RsassaPssSha512 => ClassicalAlgorithm::RsaPssSha512,
            Self::RsassaPkcs1V15Sha256 => ClassicalAlgorithm::RsaPkcs1v15Sha256,
            Self::RsassaPkcs1V15Sha384 => ClassicalAlgorithm::RsaPkcs1v15Sha384,
            Self::RsassaPkcs1V15Sha512 => ClassicalAlgorithm::RsaPkcs1v15Sha512,
            Self::EcdsaSha256 => ClassicalAlgorithm::EcdsaP256Sha256,
            Self::EcdsaSha384 => ClassicalAlgorithm::EcdsaP384Sha384,
            Self::MlDsaShake256 => return None,
        })
    }

    /// The KMS algorithm for a classical one.
    pub fn from_classical(algorithm: ClassicalAlgorithm) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|a| a.classical() == Some(algorithm))
    }

    /// Whether the algorithm is post-quantum.
    pub fn is_post_quantum(self) -> bool {
        matches!(self, Self::MlDsaShake256)
    }
}

impl fmt::Display for AwsSigningAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An encryption algorithm of `Encrypt` / `Decrypt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AwsEncryptionAlgorithm {
    /// AES-256-GCM inside KMS, for symmetric keys.
    SymmetricDefault,
    /// RSAES-OAEP with SHA-256, for RSA keys. Classical only.
    RsaesOaepSha256,
}

impl AwsEncryptionAlgorithm {
    /// The service's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SymmetricDefault => "SYMMETRIC_DEFAULT",
            Self::RsaesOaepSha256 => "RSAES_OAEP_SHA_256",
        }
    }
}

/// What `Sign` signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AwsMessage<'a> {
    /// The message itself (at most 4096 bytes; hashed by the service).
    Raw(&'a [u8]),
    /// A digest of the algorithm's hash length (classical algorithms).
    Digest(&'a [u8]),
    /// The 64-byte ML-DSA μ (FIPS 204 section 6.2).
    ExternalMu(&'a [u8; 64]),
}

/// Metadata of a KMS key (`KeyMetadata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsKeyMetadata {
    pub(crate) key_id: String,
    pub(crate) arn: String,
    pub(crate) key_spec: AwsKeySpec,
    pub(crate) key_usage: AwsKeyUsage,
    pub(crate) key_state: AwsKeyState,
    pub(crate) enabled: bool,
    pub(crate) creation_date: SystemTime,
    pub(crate) description: String,
    pub(crate) signing_algorithms: Vec<String>,
    pub(crate) encryption_algorithms: Vec<String>,
}

impl AwsKeyMetadata {
    /// The key id (a UUID).
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// The key ARN.
    pub fn arn(&self) -> &str {
        &self.arn
    }

    /// The key material type.
    pub fn key_spec(&self) -> &AwsKeySpec {
        &self.key_spec
    }

    /// The key usage.
    pub fn key_usage(&self) -> &AwsKeyUsage {
        &self.key_usage
    }

    /// The lifecycle state.
    pub fn key_state(&self) -> &AwsKeyState {
        &self.key_state
    }

    /// Whether the key is enabled.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// When the key was created (whole seconds).
    pub fn creation_date(&self) -> SystemTime {
        self.creation_date
    }

    /// The description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The signing algorithms the service allows (names as sent).
    pub fn signing_algorithms(&self) -> &[String] {
        &self.signing_algorithms
    }

    /// The encryption algorithms the service allows (names as sent).
    pub fn encryption_algorithms(&self) -> &[String] {
        &self.encryption_algorithms
    }
}

/// The public half of an asymmetric KMS key (`GetPublicKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsPublicKey {
    pub(crate) arn: String,
    pub(crate) spki_der: Vec<u8>,
    pub(crate) key_spec: AwsKeySpec,
    pub(crate) key_usage: AwsKeyUsage,
}

impl AwsPublicKey {
    /// The key ARN.
    pub fn arn(&self) -> &str {
        &self.arn
    }

    /// The DER `SubjectPublicKeyInfo`.
    pub fn spki_der(&self) -> &[u8] {
        &self.spki_der
    }

    /// The key material type.
    pub fn key_spec(&self) -> &AwsKeySpec {
        &self.key_spec
    }

    /// The key usage.
    pub fn key_usage(&self) -> &AwsKeyUsage {
        &self.key_usage
    }

    /// The key as a legalis-crypto classical key (RSA or ECDSA P-256 /
    /// P-384), if it is one.
    pub fn classical(&self) -> Option<ClassicalPublicKey> {
        ClassicalPublicKey::from_spki_der(&self.spki_der).ok()
    }

    /// The ML-DSA parameter set and raw public key, for ML-DSA keys.
    pub fn ml_dsa(&self) -> Option<(MlDsaLevel, Vec<u8>)> {
        let spki = SubjectPublicKeyInfo::from_der(&self.spki_der).ok()?;
        let level = match spki.algorithm() {
            PublicKeyAlgorithm::MlDsa44 => MlDsaLevel::MlDsa44,
            PublicKeyAlgorithm::MlDsa65 => MlDsaLevel::MlDsa65,
            PublicKeyAlgorithm::MlDsa87 => MlDsaLevel::MlDsa87,
            _ => return None,
        };
        Some((level, spki.key_bytes().to_vec()))
    }
}

/// A key to create (`CreateKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AwsCreateKey {
    pub(crate) key_spec: AwsKeySpec,
    pub(crate) key_usage: AwsKeyUsage,
    pub(crate) description: String,
    pub(crate) tags: BTreeMap<String, String>,
}

impl AwsCreateKey {
    /// A key of this type and usage.
    pub fn new(key_spec: AwsKeySpec, key_usage: AwsKeyUsage) -> Self {
        Self {
            key_spec,
            key_usage,
            description: String::new(),
            tags: BTreeMap::new(),
        }
    }

    /// An ML-DSA-65 signing key (post-quantum).
    pub fn ml_dsa_65() -> Self {
        Self::new(AwsKeySpec::MlDsa65, AwsKeyUsage::SignVerify)
    }

    /// A symmetric encryption key (`SYMMETRIC_DEFAULT`).
    pub fn symmetric() -> Self {
        Self::new(AwsKeySpec::SymmetricDefault, AwsKeyUsage::EncryptDecrypt)
    }

    /// A description (never put secrets here: it is shown in logs and the
    /// console).
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// A tag.
    pub fn tag(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.tags.insert(key.into(), value.into());
        self
    }
}

/// One entry of `ListKeys`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AwsKeyListEntry {
    pub(crate) key_id: String,
    pub(crate) key_arn: String,
}

impl AwsKeyListEntry {
    /// The key id.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// The key ARN.
    pub fn key_arn(&self) -> &str {
        &self.key_arn
    }
}

/// One page of `ListKeys`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AwsKeyPage {
    pub(crate) keys: Vec<AwsKeyListEntry>,
    pub(crate) next_marker: Option<String>,
}

impl AwsKeyPage {
    /// The keys.
    pub fn keys(&self) -> &[AwsKeyListEntry] {
        &self.keys
    }

    /// The marker of the next page, if there is one.
    pub fn next_marker(&self) -> Option<&str> {
        self.next_marker.as_deref()
    }
}

/// A signature made by KMS and verified locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsSignature {
    pub(crate) arn: String,
    pub(crate) algorithm: AwsSigningAlgorithm,
    pub(crate) bytes: Vec<u8>,
}

impl AwsSignature {
    /// The ARN of the key that signed.
    pub fn arn(&self) -> &str {
        &self.arn
    }

    /// The algorithm.
    pub fn algorithm(&self) -> AwsSigningAlgorithm {
        self.algorithm
    }

    /// The signature as the service encodes it (DER for ECDSA, the PKCS #1
    /// octet string for RSA, the FIPS 204 encoding for ML-DSA).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Take the bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// A data key from `GenerateDataKey`: the plaintext (zeroised on drop,
/// never printed) and the same key encrypted under the KMS key.
pub struct AwsDataKey {
    pub(crate) arn: String,
    pub(crate) plaintext: SymmetricKey,
    pub(crate) ciphertext_blob: Vec<u8>,
}

impl fmt::Debug for AwsDataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsDataKey")
            .field("arn", &self.arn)
            .field("plaintext", &"<redacted>")
            .field("ciphertext_blob_len", &self.ciphertext_blob.len())
            .finish()
    }
}

impl AwsDataKey {
    /// The ARN of the KMS key that encrypted it.
    pub fn arn(&self) -> &str {
        &self.arn
    }

    /// The plaintext key.
    pub fn plaintext(&self) -> &SymmetricKey {
        &self.plaintext
    }

    /// The key encrypted under the KMS key (keep it next to the data).
    pub fn ciphertext_blob(&self) -> &[u8] {
        &self.ciphertext_blob
    }

    /// Both parts.
    pub fn into_parts(self) -> (SymmetricKey, Vec<u8>) {
        (self.plaintext, self.ciphertext_blob)
    }
}
