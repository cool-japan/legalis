//! JSON Web Keys (RFC 7517) and key sets.

use serde_json::{Map, Value};

use crate::encoding::{base64url_decode, base64url_encode};
use crate::error::{CryptoError, Result};
use crate::json_strict::parse_object;
use crate::secret::SecretBytes;

/// Largest JWK / JWKS document accepted, in bytes.
pub const MAX_JWKS_LEN: usize = 1024 * 1024;
/// Most keys accepted in one JWKS.
pub const MAX_JWKS_KEYS: usize = 128;

/// The key material of a [`Jwk`].
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum JwkMaterial {
    /// `kty: "OKP"`, `crv: "Ed25519"`.
    Ed25519([u8; 32]),
    /// `kty: "EC"`, `crv: "P-256"`: uncompressed SEC1 point `04 ‖ x ‖ y`.
    P256(Vec<u8>),
    /// `kty: "RSA"`: big-endian modulus and exponent.
    Rsa { n: Vec<u8>, e: Vec<u8> },
    /// `kty: "oct"`: a symmetric secret.
    Oct(SecretBytes),
}

/// One JSON Web Key, parsed strictly.
///
/// Supported: `OKP` / `Ed25519` (`x`), `EC` / `P-256` (`x`, `y`, each 32
/// bytes), `RSA` (`n`, `e`), `oct` (`k`). Members are base64url without
/// padding. Asymmetric keys that carry private members (`d`, `p`, `q`,
/// `dp`, `dq`, `qi`, `oth`) are rejected: a verification key set must not
/// contain private keys. Unknown members are ignored (RFC 7517 §4).
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::Jwk;
///
/// let jwk = Jwk::from_json(r#"{"kty":"OKP","crv":"Ed25519","kid":"k1",
///     "x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}"#)?;
/// assert_eq!(jwk.kty(), "OKP");
/// assert_eq!(jwk.kid(), Some("k1"));
/// assert!(Jwk::from_json(r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo",
///     "d":"nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A"}"#).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Jwk {
    material: JwkMaterial,
    kid: Option<String>,
    alg: Option<String>,
    key_use: Option<String>,
    key_ops: Option<Vec<String>>,
}

fn str_member<'a>(m: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>> {
    match m.get(name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(CryptoError::malformed(
            "JWK",
            format!("member {name:?} must be a string"),
        )),
    }
}

fn required_b64(m: &Map<String, Value>, name: &str) -> Result<Vec<u8>> {
    let text = str_member(m, name)?
        .ok_or_else(|| CryptoError::malformed("JWK", format!("missing member {name:?}")))?;
    base64url_decode(text)
}

fn fixed32(m: &Map<String, Value>, name: &str) -> Result<[u8; 32]> {
    let v = required_b64(m, name)?;
    v.try_into()
        .map_err(|_| CryptoError::malformed("JWK", format!("member {name:?} must be 32 bytes")))
}

impl Jwk {
    /// Parses one JWK from JSON text.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid JSON, duplicate members,
    /// missing or badly encoded members, private members on an asymmetric
    /// key; [`CryptoError::UnsupportedAlgorithm`] for an unsupported `kty`
    /// or `crv`; [`CryptoError::LimitExceeded`] for oversized input.
    pub fn from_json(text: &str) -> Result<Self> {
        if text.len() > MAX_JWKS_LEN {
            return Err(CryptoError::limit("JWK larger than 1 MiB"));
        }
        Self::from_map(&parse_object("JWK", text.as_bytes())?)
    }

    pub(crate) fn from_map(m: &Map<String, Value>) -> Result<Self> {
        let kty = str_member(m, "kty")?
            .ok_or_else(|| CryptoError::malformed("JWK", "missing member \"kty\""))?;
        if kty != "oct" {
            for private in ["d", "p", "q", "dp", "dq", "qi", "oth"] {
                if m.contains_key(private) {
                    return Err(CryptoError::malformed(
                        "JWK",
                        "asymmetric key carries private members",
                    ));
                }
            }
        }
        let crv = str_member(m, "crv")?;
        let material = match (kty, crv) {
            ("OKP", Some("Ed25519")) => JwkMaterial::Ed25519(fixed32(m, "x")?),
            ("EC", Some("P-256")) => {
                let mut point = Vec::with_capacity(65);
                point.push(0x04);
                point.extend_from_slice(&fixed32(m, "x")?);
                point.extend_from_slice(&fixed32(m, "y")?);
                JwkMaterial::P256(point)
            }
            ("RSA", _) => JwkMaterial::Rsa {
                n: required_b64(m, "n")?,
                e: required_b64(m, "e")?,
            },
            ("oct", _) => JwkMaterial::Oct(SecretBytes::from_vec(required_b64(m, "k")?)),
            (kty, crv) => {
                return Err(CryptoError::UnsupportedAlgorithm {
                    algorithm: format!("JWK kty {kty:?} crv {crv:?}").into(),
                });
            }
        };
        let key_ops = match m.get("key_ops") {
            None => None,
            Some(Value::Array(a)) => Some(
                a.iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| CryptoError::malformed("JWK", "key_ops must be strings"))
                    })
                    .collect::<Result<Vec<_>>>()?,
            ),
            Some(_) => return Err(CryptoError::malformed("JWK", "key_ops must be an array")),
        };
        Ok(Self {
            material,
            kid: str_member(m, "kid")?.map(str::to_owned),
            alg: str_member(m, "alg")?.map(str::to_owned),
            key_use: str_member(m, "use")?.map(str::to_owned),
            key_ops,
        })
    }

    /// An Ed25519 public JWK, for publishing a verification key.
    #[must_use]
    pub fn ed25519(public: [u8; 32], kid: Option<String>) -> Self {
        Self {
            material: JwkMaterial::Ed25519(public),
            kid,
            alg: Some("EdDSA".to_owned()),
            key_use: Some("sig".to_owned()),
            key_ops: None,
        }
    }

    /// The JSON form (public members only; an `oct` key's secret is
    /// written as `k`).
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut m = Map::new();
        match &self.material {
            JwkMaterial::Ed25519(x) => {
                m.insert("kty".into(), "OKP".into());
                m.insert("crv".into(), "Ed25519".into());
                m.insert("x".into(), base64url_encode(x).into());
            }
            JwkMaterial::P256(p) => {
                m.insert("kty".into(), "EC".into());
                m.insert("crv".into(), "P-256".into());
                m.insert("x".into(), base64url_encode(&p[1..33]).into());
                m.insert("y".into(), base64url_encode(&p[33..]).into());
            }
            JwkMaterial::Rsa { n, e } => {
                m.insert("kty".into(), "RSA".into());
                m.insert("n".into(), base64url_encode(n).into());
                m.insert("e".into(), base64url_encode(e).into());
            }
            JwkMaterial::Oct(k) => {
                m.insert("kty".into(), "oct".into());
                m.insert("k".into(), base64url_encode(k.expose()).into());
            }
        }
        if let Some(kid) = &self.kid {
            m.insert("kid".into(), kid.clone().into());
        }
        if let Some(alg) = &self.alg {
            m.insert("alg".into(), alg.clone().into());
        }
        if let Some(u) = &self.key_use {
            m.insert("use".into(), u.clone().into());
        }
        Value::Object(m)
    }

    /// The `kty` value.
    #[must_use]
    pub fn kty(&self) -> &'static str {
        match self.material {
            JwkMaterial::Ed25519(_) => "OKP",
            JwkMaterial::P256(_) => "EC",
            JwkMaterial::Rsa { .. } => "RSA",
            JwkMaterial::Oct(_) => "oct",
        }
    }

    /// The `kid`, if present.
    #[must_use]
    pub fn kid(&self) -> Option<&str> {
        self.kid.as_deref()
    }

    /// The `alg`, if present.
    #[must_use]
    pub fn alg(&self) -> Option<&str> {
        self.alg.as_deref()
    }

    /// The `use`, if present.
    #[must_use]
    pub fn key_use(&self) -> Option<&str> {
        self.key_use.as_deref()
    }

    pub(crate) fn material(&self) -> &JwkMaterial {
        &self.material
    }

    /// `true` unless `use` or `key_ops` exclude signature verification.
    pub(crate) fn allows_verification(&self) -> bool {
        self.key_use.as_deref().is_none_or(|u| u == "sig")
            && self
                .key_ops
                .as_ref()
                .is_none_or(|ops| ops.iter().any(|o| o == "verify"))
    }
}

impl std::fmt::Debug for Jwk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Jwk({}, kid {:?}, alg {:?})",
            self.kty(),
            self.kid,
            self.alg
        )
    }
}

/// A JSON Web Key Set (`{"keys": [...]}`).
///
/// Keys of unsupported types are skipped (an identity provider may publish
/// key types this verifier does not use); malformed keys of supported types
/// fail the whole set.
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::JwkSet;
///
/// let set = JwkSet::from_json(r#"{"keys":[
///   {"kty":"OKP","crv":"Ed25519","kid":"a","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"},
///   {"kty":"OKP","crv":"X448","kid":"b","x":"AA"}]}"#)?;
/// assert_eq!(set.keys().len(), 1);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JwkSet {
    keys: Vec<Jwk>,
}

impl JwkSet {
    /// Parses a JWKS document.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid JSON, a missing `keys` array
    /// or a malformed supported key; [`CryptoError::LimitExceeded`] above
    /// [`MAX_JWKS_LEN`] bytes or [`MAX_JWKS_KEYS`] keys.
    pub fn from_json(text: &str) -> Result<Self> {
        if text.len() > MAX_JWKS_LEN {
            return Err(CryptoError::limit("JWKS larger than 1 MiB"));
        }
        let doc = parse_object("JWKS", text.as_bytes())?;
        let Some(Value::Array(entries)) = doc.get("keys") else {
            return Err(CryptoError::malformed("JWKS", "missing \"keys\" array"));
        };
        if entries.len() > MAX_JWKS_KEYS {
            return Err(CryptoError::limit(format!(
                "JWKS with more than {MAX_JWKS_KEYS} keys"
            )));
        }
        let mut keys = Vec::with_capacity(entries.len());
        for entry in entries {
            let Value::Object(m) = entry else {
                return Err(CryptoError::malformed("JWKS", "key is not an object"));
            };
            match Jwk::from_map(m) {
                Ok(k) => keys.push(k),
                Err(e) if e.is_unsupported() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self { keys })
    }

    /// A set of the given keys.
    #[must_use]
    pub fn new(keys: Vec<Jwk>) -> Self {
        Self { keys }
    }

    /// The keys.
    #[must_use]
    pub fn keys(&self) -> &[Jwk] {
        &self.keys
    }

    /// The JSON form `{"keys":[...]}`.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        serde_json::json!({ "keys": self.keys.iter().map(Jwk::to_json_value).collect::<Vec<_>>() })
    }
}
