//! Request and answer types of the Azure Key Vault client.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeyType, ClassicalPublicKey};

use crate::kms::string_enum::string_enum;

string_enum! {
    /// A key type (`kty`).
    pub enum KeyVaultKeyType {
        /// Elliptic curve, software-protected. Classical only.
        Ec => "EC",
        /// Elliptic curve in an HSM. Classical only.
        EcHsm => "EC-HSM",
        /// RSA, software-protected. Classical only.
        Rsa => "RSA",
        /// RSA in an HSM. Classical only.
        RsaHsm => "RSA-HSM",
        /// Symmetric key (Managed HSM only).
        Oct => "oct",
        /// Symmetric key in an HSM (Managed HSM only).
        OctHsm => "oct-HSM",
    }
}

impl KeyVaultKeyType {
    /// Whether keys of this type are elliptic-curve keys.
    pub fn is_ec(&self) -> bool {
        matches!(self, Self::Ec | Self::EcHsm)
    }

    /// Whether keys of this type are RSA keys.
    pub fn is_rsa(&self) -> bool {
        matches!(self, Self::Rsa | Self::RsaHsm)
    }
}

string_enum! {
    /// An elliptic curve (`crv`).
    pub enum KeyVaultCurve {
        /// NIST P-256.
        P256 => "P-256",
        /// NIST P-384.
        P384 => "P-384",
        /// NIST P-521 (not supported by this crate's local verification).
        P521 => "P-521",
        /// secp256k1 (not supported by this crate's local verification).
        P256K => "P-256K",
    }
}

string_enum! {
    /// A key operation (`key_ops`).
    pub enum KeyVaultKeyOperation {
        /// Sign a digest.
        Sign => "sign",
        /// Verify a signature.
        Verify => "verify",
        /// Wrap a key.
        WrapKey => "wrapKey",
        /// Unwrap a key.
        UnwrapKey => "unwrapKey",
        /// Encrypt.
        Encrypt => "encrypt",
        /// Decrypt.
        Decrypt => "decrypt",
        /// Import key material.
        Import => "import",
        /// Release an exportable key.
        Export => "export",
    }
}

/// The signature algorithms whose results this crate verifies locally.
/// All are classical (not post-quantum): Key Vault offers no
/// post-quantum signature algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyVaultSignatureAlgorithm {
    /// ECDSA P-256 with SHA-256 (`ES256`).
    Es256,
    /// ECDSA P-384 with SHA-384 (`ES384`).
    Es384,
    /// RSASSA-PKCS1-v1_5 with SHA-256 (`RS256`).
    Rs256,
    /// RSASSA-PKCS1-v1_5 with SHA-384 (`RS384`).
    Rs384,
    /// RSASSA-PKCS1-v1_5 with SHA-512 (`RS512`).
    Rs512,
    /// RSASSA-PSS with SHA-256 (`PS256`).
    Ps256,
    /// RSASSA-PSS with SHA-384 (`PS384`).
    Ps384,
    /// RSASSA-PSS with SHA-512 (`PS512`).
    Ps512,
}

impl KeyVaultSignatureAlgorithm {
    /// Every algorithm.
    pub const ALL: [Self; 8] = [
        Self::Es256,
        Self::Es384,
        Self::Rs256,
        Self::Rs384,
        Self::Rs512,
        Self::Ps256,
        Self::Ps384,
        Self::Ps512,
    ];

    /// The JWA name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Ps256 => "PS256",
            Self::Ps384 => "PS384",
            Self::Ps512 => "PS512",
        }
    }

    /// The algorithm for a JWA name.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == text)
    }

    /// The legalis-crypto algorithm.
    pub fn classical(self) -> ClassicalAlgorithm {
        match self {
            Self::Es256 => ClassicalAlgorithm::EcdsaP256Sha256,
            Self::Es384 => ClassicalAlgorithm::EcdsaP384Sha384,
            Self::Rs256 => ClassicalAlgorithm::RsaPkcs1v15Sha256,
            Self::Rs384 => ClassicalAlgorithm::RsaPkcs1v15Sha384,
            Self::Rs512 => ClassicalAlgorithm::RsaPkcs1v15Sha512,
            Self::Ps256 => ClassicalAlgorithm::RsaPssSha256,
            Self::Ps384 => ClassicalAlgorithm::RsaPssSha384,
            Self::Ps512 => ClassicalAlgorithm::RsaPssSha512,
        }
    }

    /// The algorithm for a legalis-crypto algorithm.
    pub fn from_classical(algorithm: ClassicalAlgorithm) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.classical() == algorithm)
    }

    /// The digest length the service expects.
    pub fn digest_len(self) -> usize {
        self.classical().digest_len()
    }
}

/// The key-encryption algorithms offered: RSA-OAEP with SHA-256 and MGF1
/// SHA-256 (`RSA-OAEP-256`). Classical only. `RSA-OAEP` (SHA-1) and
/// `RSA1_5` are not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum KeyVaultEncryptionAlgorithm {
    /// `RSA-OAEP-256`.
    #[default]
    RsaOaep256,
}

impl KeyVaultEncryptionAlgorithm {
    /// The JWA name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RsaOaep256 => "RSA-OAEP-256",
        }
    }
}

/// What to create (`POST /keys/{name}/create`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyVaultCreateKey {
    pub(crate) kty: KeyVaultKeyType,
    pub(crate) key_size: Option<u32>,
    pub(crate) curve: Option<KeyVaultCurve>,
    pub(crate) key_ops: Vec<KeyVaultKeyOperation>,
    pub(crate) tags: BTreeMap<String, String>,
}

impl KeyVaultCreateKey {
    /// An elliptic-curve signing key (operations `sign`, `verify`).
    pub fn ec(curve: KeyVaultCurve) -> Self {
        Self {
            kty: KeyVaultKeyType::Ec,
            key_size: None,
            curve: Some(curve),
            key_ops: vec![KeyVaultKeyOperation::Sign, KeyVaultKeyOperation::Verify],
            tags: BTreeMap::new(),
        }
    }

    /// An RSA signing key of `bits` (operations `sign`, `verify`).
    pub fn rsa_signing(bits: u32) -> Self {
        Self {
            kty: KeyVaultKeyType::Rsa,
            key_size: Some(bits),
            curve: None,
            key_ops: vec![KeyVaultKeyOperation::Sign, KeyVaultKeyOperation::Verify],
            tags: BTreeMap::new(),
        }
    }

    /// An RSA key-wrapping key of `bits` (operations `wrapKey`,
    /// `unwrapKey`, `encrypt`, `decrypt`).
    pub fn rsa_wrapping(bits: u32) -> Self {
        Self {
            kty: KeyVaultKeyType::Rsa,
            key_size: Some(bits),
            curve: None,
            key_ops: vec![
                KeyVaultKeyOperation::WrapKey,
                KeyVaultKeyOperation::UnwrapKey,
                KeyVaultKeyOperation::Encrypt,
                KeyVaultKeyOperation::Decrypt,
            ],
            tags: BTreeMap::new(),
        }
    }

    /// Keep the key in an HSM (`EC-HSM` / `RSA-HSM`; Premium vaults and
    /// Managed HSM).
    pub fn hsm(mut self) -> Self {
        self.kty = match self.kty {
            KeyVaultKeyType::Ec => KeyVaultKeyType::EcHsm,
            KeyVaultKeyType::Rsa => KeyVaultKeyType::RsaHsm,
            other => other,
        };
        self
    }

    /// Replace the permitted operations.
    pub fn key_ops(mut self, ops: impl IntoIterator<Item = KeyVaultKeyOperation>) -> Self {
        self.key_ops = ops.into_iter().collect();
        self
    }

    /// Add a tag.
    pub fn tag(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.tags.insert(name.into(), value.into());
        self
    }
}

/// A key's public half and attributes.
#[derive(Debug, Clone)]
pub struct KeyVaultKey {
    pub(crate) kid: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) kty: KeyVaultKeyType,
    pub(crate) key_ops: Vec<KeyVaultKeyOperation>,
    pub(crate) enabled: bool,
    pub(crate) created: Option<SystemTime>,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) public: Option<ClassicalPublicKey>,
}

impl KeyVaultKey {
    /// The full key identifier (`https://<vault>/keys/<name>/<version>`).
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// The key name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The key version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The key type.
    pub fn key_type(&self) -> &KeyVaultKeyType {
        &self.kty
    }

    /// The permitted operations.
    pub fn key_ops(&self) -> &[KeyVaultKeyOperation] {
        &self.key_ops
    }

    /// Whether the key is enabled.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// When the key version was created.
    pub fn created(&self) -> Option<SystemTime> {
        self.created
    }

    /// The tags.
    pub fn tags(&self) -> &BTreeMap<String, String> {
        &self.tags
    }

    /// The public key (P-256, P-384 or RSA); `None` for curves this crate
    /// does not support and symmetric keys.
    pub fn public_key(&self) -> Option<&ClassicalPublicKey> {
        self.public.as_ref()
    }

    /// Whether `op` is permitted.
    pub fn permits(&self, op: &KeyVaultKeyOperation) -> bool {
        self.key_ops.contains(op)
    }
}

/// One entry of a key listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyVaultKeyItem {
    pub(crate) kid: String,
    pub(crate) name: String,
    pub(crate) version: Option<String>,
    pub(crate) enabled: bool,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) managed: bool,
}

impl KeyVaultKeyItem {
    /// The key identifier (with a version for version listings).
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// The key name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The version, for version listings.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// Whether the key (version) is enabled.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The tags.
    pub fn tags(&self) -> &BTreeMap<String, String> {
        &self.tags
    }

    /// Whether the key's lifetime is managed by Key Vault (certificate keys).
    pub fn managed(&self) -> bool {
        self.managed
    }
}

/// A signature returned by `sign`, already verified locally. ECDSA
/// signatures are `r || s` (IEEE P1363), as JWS uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyVaultSignature {
    pub(crate) kid: String,
    pub(crate) algorithm: KeyVaultSignatureAlgorithm,
    pub(crate) bytes: Vec<u8>,
}

impl KeyVaultSignature {
    /// The key version that signed.
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// The algorithm.
    pub fn algorithm(&self) -> KeyVaultSignatureAlgorithm {
        self.algorithm
    }

    /// The signature bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The signature bytes, owned.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// The parsed parts of a key identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kid {
    pub(crate) name: String,
    pub(crate) version: Option<String>,
}

/// Whether `name` is a valid key name (1 to 127 letters, digits, `-`).
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 127
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `version` is a valid version (1 to 64 letters and digits).
pub(crate) fn valid_version(version: &str) -> bool {
    !version.is_empty() && version.len() <= 64 && version.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Parses `<vault>/keys/<name>[/<version>]` for this vault, strictly.
pub(crate) fn parse_kid(vault: &str, kid: &str) -> Result<Kid, String> {
    let rest = kid
        .strip_prefix(vault)
        .and_then(|r| r.strip_prefix("/keys/"))
        .ok_or("the key identifier names another vault")?;
    let mut parts = rest.split('/');
    let name = parts.next().unwrap_or_default();
    let version = parts.next().filter(|v| !v.is_empty());
    if parts.next().is_some() || !valid_name(name) {
        return Err("malformed key identifier".into());
    }
    if let Some(v) = version
        && !valid_version(v)
    {
        return Err("malformed key version".into());
    }
    Ok(Kid {
        name: name.to_string(),
        version: version.map(str::to_string),
    })
}

fn b64url(value: Option<&serde_json::Value>, what: &str, max: usize) -> Result<Vec<u8>, String> {
    let text = value
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("{what} is missing"))?;
    if text.len() > max * 4 / 3 + 4 {
        return Err(format!("{what} is too long"));
    }
    B64URL
        .decode(text.trim_end_matches('='))
        .map_err(|_| format!("{what} is not base64url"))
}

/// The public key of a JWK as Key Vault returns it.
pub(crate) fn parse_public_jwk(
    jwk: &serde_json::Value,
    kty: &KeyVaultKeyType,
) -> Result<Option<ClassicalPublicKey>, String> {
    if kty.is_ec() {
        let curve = jwk
            .get("crv")
            .and_then(serde_json::Value::as_str)
            .ok_or("crv is missing")?;
        let (key_type, len) = match KeyVaultCurve::parse(curve) {
            KeyVaultCurve::P256 => (ClassicalKeyType::EcP256, 32),
            KeyVaultCurve::P384 => (ClassicalKeyType::EcP384, 48),
            _ => return Ok(None),
        };
        let x = b64url(jwk.get("x"), "x", 66)?;
        let y = b64url(jwk.get("y"), "y", 66)?;
        if x.len() != len || y.len() != len {
            return Err("the curve point has the wrong length".into());
        }
        let mut point = Vec::with_capacity(1 + 2 * len);
        point.push(0x04);
        point.extend_from_slice(&x);
        point.extend_from_slice(&y);
        return ClassicalPublicKey::from_sec1(key_type, &point)
            .map(Some)
            .map_err(|e| format!("the EC public key: {e}"));
    }
    if kty.is_rsa() {
        let n = b64url(jwk.get("n"), "n", 1025)?;
        let e = b64url(jwk.get("e"), "e", 16)?;
        // RFC 7518 forbids leading zero octets, but Key Vault
        // implementations encode the modulus as a signed big-endian integer
        // (one leading 0x00 when the top bit is set): accept and drop them.
        let strip = |bytes: &[u8]| -> Vec<u8> {
            let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
            bytes[start..].to_vec()
        };
        return ClassicalPublicKey::from_rsa_components(&strip(&n), &strip(&e))
            .map(Some)
            .map_err(|e| format!("the RSA public key: {e}"));
    }
    Ok(None)
}

pub(crate) fn tags_from(
    value: Option<&serde_json::Value>,
) -> Result<BTreeMap<String, String>, String> {
    let mut tags = BTreeMap::new();
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(tags);
    };
    let object = value.as_object().ok_or("tags is not an object")?;
    if object.len() > 50 {
        return Err("more than 50 tags".into());
    }
    for (k, v) in object {
        let v = v.as_str().ok_or("a tag value is not a string")?;
        if k.len() > 512 || v.len() > 512 {
            return Err("a tag is too long".into());
        }
        tags.insert(k.clone(), v.to_string());
    }
    Ok(tags)
}

pub(crate) fn time_from(value: Option<&serde_json::Value>) -> Option<SystemTime> {
    value
        .and_then(serde_json::Value::as_u64)
        .and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)))
}

/// Parses a key bundle (`{"key": JWK, "attributes": {...}, "tags": {...}}`).
pub(crate) fn parse_key_bundle(
    vault: &str,
    body: &serde_json::Value,
) -> Result<KeyVaultKey, String> {
    let jwk = body.get("key").ok_or("key is missing")?;
    let kid = jwk
        .get("kid")
        .and_then(serde_json::Value::as_str)
        .ok_or("kid is missing")?;
    let parsed = parse_kid(vault, kid)?;
    let version = parsed.version.ok_or("the key identifier has no version")?;
    let kty = KeyVaultKeyType::parse(
        jwk.get("kty")
            .and_then(serde_json::Value::as_str)
            .ok_or("kty is missing")?,
    );
    let key_ops = jwk
        .get("key_ops")
        .and_then(serde_json::Value::as_array)
        .map(|ops| {
            ops.iter()
                .take(16)
                .filter_map(serde_json::Value::as_str)
                .map(KeyVaultKeyOperation::parse)
                .collect()
        })
        .unwrap_or_default();
    let attributes = body.get("attributes");
    let enabled = attributes
        .and_then(|a| a.get("enabled"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let created = time_from(attributes.and_then(|a| a.get("created")));
    let public = parse_public_jwk(jwk, &kty)?;
    Ok(KeyVaultKey {
        kid: kid.to_string(),
        name: parsed.name,
        version,
        kty,
        key_ops,
        enabled,
        created,
        tags: tags_from(body.get("tags"))?,
        public,
    })
}

/// Parses one item of a key listing.
pub(crate) fn parse_key_item(
    vault: &str,
    item: &serde_json::Value,
) -> Result<KeyVaultKeyItem, String> {
    let kid = item
        .get("kid")
        .and_then(serde_json::Value::as_str)
        .ok_or("kid is missing")?;
    let parsed = parse_kid(vault, kid)?;
    let enabled = item
        .get("attributes")
        .and_then(|a| a.get("enabled"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    Ok(KeyVaultKeyItem {
        kid: kid.to_string(),
        name: parsed.name,
        version: parsed.version,
        enabled,
        tags: tags_from(item.get("tags"))?,
        managed: item
            .get("managed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const VAULT: &str = "https://example.vault.azure.net";

    #[test]
    fn key_identifiers_are_parsed_strictly() {
        assert_eq!(
            parse_kid(VAULT, "https://example.vault.azure.net/keys/k-1/0123abcd"),
            Ok(Kid {
                name: "k-1".into(),
                version: Some("0123abcd".into())
            })
        );
        assert!(matches!(
            parse_kid(VAULT, "https://example.vault.azure.net/keys/k"),
            Ok(Kid { version: None, .. })
        ));
        for bad in [
            "https://other.vault.azure.net/keys/k/1",
            "https://example.vault.azure.net.evil/keys/k/1",
            "https://example.vault.azure.net/secrets/k/1",
            "https://example.vault.azure.net/keys/k/1/2",
            "https://example.vault.azure.net/keys/k_1/1",
            "https://example.vault.azure.net/keys//1",
            "https://example.vault.azure.net/keys/k/v-1",
        ] {
            assert!(parse_kid(VAULT, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn jwks_round_trip_through_legalis_crypto() -> Result<(), Box<dyn std::error::Error>> {
        use legalis_crypto::classical::{ClassicalKeySpec, ClassicalPrivateKey};
        for spec in [
            ClassicalKeySpec::EcP256,
            ClassicalKeySpec::EcP384,
            ClassicalKeySpec::Rsa2048,
        ] {
            let key = ClassicalPrivateKey::generate(spec)?;
            let mut jwk: serde_json::Value = serde_json::from_str(&key.public_key().to_jwk()?)?;
            let kty = KeyVaultKeyType::parse(jwk["kty"].as_str().unwrap_or_default());
            if let Some(map) = jwk.as_object_mut() {
                map.insert("kid".into(), format!("{VAULT}/keys/k/1").into());
            }
            let parsed = parse_public_jwk(&jwk, &kty)?.ok_or("no key")?;
            assert_eq!(parsed.key_id(), key.public_key().key_id());
        }
        Ok(())
    }

    #[test]
    fn rsa_moduli_with_a_sign_octet_are_accepted() -> Result<(), Box<dyn std::error::Error>> {
        use legalis_crypto::classical::{ClassicalKeySpec, ClassicalPrivateKey};
        let key = ClassicalPrivateKey::generate(ClassicalKeySpec::Rsa2048)?;
        let (n, e) = key.public_key().rsa_components().ok_or("not RSA")?;
        let mut signed = vec![0_u8];
        signed.extend_from_slice(&n);
        let jwk = serde_json::json!({ "kty": "RSA", "n": B64URL.encode(&signed), "e": B64URL.encode(&e) });
        let parsed = parse_public_jwk(&jwk, &KeyVaultKeyType::Rsa)?.ok_or("no key")?;
        assert_eq!(parsed.key_id(), key.public_key().key_id());
        Ok(())
    }

    proptest! {
        #[test]
        fn kid_parser_never_panics(text in ".{0,200}") {
            let _ = parse_kid(VAULT, &text);
        }

        #[test]
        fn kid_parser_accepts_valid_identifiers(
            name in "[A-Za-z0-9-]{1,127}",
            version in proptest::option::of("[a-f0-9]{32}"),
        ) {
            let kid = match &version {
                Some(v) => format!("{VAULT}/keys/{name}/{v}"),
                None => format!("{VAULT}/keys/{name}"),
            };
            prop_assert_eq!(parse_kid(VAULT, &kid), Ok(Kid { name, version }));
        }

        #[test]
        fn bundle_parser_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                let _ = parse_key_bundle(VAULT, &value);
                let _ = parse_key_item(VAULT, &value);
            }
        }

        #[test]
        fn bundle_parser_survives_arbitrary_members(
            kty in "(EC|RSA|EC-HSM|oct|[A-Z]{1,4})",
            crv in "(P-256|P-384|P-521|[A-Z-]{0,6})",
            x in "[A-Za-z0-9_-]{0,90}",
            y in "[A-Za-z0-9_-]{0,90}",
            n in "[A-Za-z0-9_-]{0,400}",
        ) {
            let body = serde_json::json!({
                "key": { "kid": format!("{VAULT}/keys/k/1"), "kty": kty, "crv": crv, "x": x, "y": y, "n": n, "e": "AQAB" },
                "attributes": { "enabled": true, "created": 1 },
            });
            let _ = parse_key_bundle(VAULT, &body);
        }
    }

    /// A key bundle with the RFC 7517 appendix A.1 P-256 key, and a listing
    /// item.
    fn bundle_samples() -> Vec<Vec<u8>> {
        [
            serde_json::json!({
                "key": {
                    "kid": format!("{VAULT}/keys/statutes/0123456789abcdef0123456789abcdef"),
                    "kty": "EC",
                    "crv": "P-256",
                    "key_ops": ["sign", "verify"],
                    "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
                    "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0",
                },
                "attributes": { "enabled": true, "created": 1_700_000_000, "updated": 1_700_000_000 },
                "tags": { "status": "active" },
            }),
            serde_json::json!({
                "kid": format!("{VAULT}/keys/statutes"),
                "attributes": { "enabled": false, "created": 1 },
                "tags": {},
            }),
        ]
        .iter()
        .map(|v| v.to_string().into_bytes())
        .collect()
    }

    #[test]
    fn bundle_samples_parse() {
        let samples = bundle_samples();
        let bundle = serde_json::from_slice::<serde_json::Value>(&samples[0]);
        assert!(bundle.is_ok_and(|b| parse_key_bundle(VAULT, &b).is_ok()));
        let item = serde_json::from_slice::<serde_json::Value>(&samples[1]);
        assert!(item.is_ok_and(|i| parse_key_item(VAULT, &i).is_ok()));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn mutated_bundles_never_panic(bytes in crate::fuzz_support::one_mutated_text(bundle_samples())) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                let _ = parse_key_bundle(VAULT, &value);
                let _ = parse_key_item(VAULT, &value);
                if let Some(jwk) = value.get("key") {
                    for kty in ["EC", "EC-HSM", "RSA", "RSA-HSM", "oct"] {
                        let _ = parse_public_jwk(jwk, &KeyVaultKeyType::parse(kty));
                    }
                }
            }
        }

        #[test]
        fn mutated_kids_never_panic(bytes in crate::fuzz_support::one_mutated_text(vec![
            format!("{VAULT}/keys/statutes/0123456789abcdef0123456789abcdef").into_bytes(),
            format!("{VAULT}/keys/statutes").into_bytes(),
        ])) {
            let _ = parse_kid(VAULT, &String::from_utf8_lossy(&bytes));
        }
    }
}
