//! Signing keys of the mock identity provider: Ed25519 (EdDSA, through
//! `legalis_crypto::jwt::JwtSigner`) and ECDSA P-256 (ES256, through
//! OxiTLS' rcgen key, with the DER signature converted to `r || s`).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use legalis_crypto::jwt::{Jwk, JwsAlgorithm, JwtSigner};
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey as LegalisSigningKey};
use rcgen::{PublicKeyData as _, SigningKey as _};
use serde_json::{Value, json};

use crate::error::NetError;

fn key_error(what: &str, err: impl std::fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("mock identity provider: {what}: {err}"),
    }
}

pub(super) enum IdpKey {
    Ed25519 {
        signer: JwtSigner,
        public: [u8; 32],
        kid: String,
    },
    P256 {
        key: Box<oxitls_rcgen::OxiEcdsaP256Key>,
        kid: String,
    },
}

impl IdpKey {
    pub(super) fn generate(alg: JwsAlgorithm, kid: String) -> Result<Self, NetError> {
        match alg {
            JwsAlgorithm::EdDsa => {
                let key = LegalisSigningKey::generate(SignatureAlgorithm::Ed25519)
                    .map_err(|e| key_error("Ed25519 key", e))?;
                let public: [u8; 32] = key
                    .public_key()
                    .material()
                    .try_into()
                    .map_err(|_| key_error("Ed25519 key", "unexpected public key length"))?;
                let signer = JwtSigner::ed25519(&key)
                    .map_err(|e| key_error("Ed25519 signer", e))?
                    .with_kid(kid.clone());
                Ok(Self::Ed25519 {
                    signer,
                    public,
                    kid,
                })
            }
            JwsAlgorithm::Es256 => Ok(Self::P256 {
                key: Box::new(
                    oxitls_rcgen::OxiEcdsaP256Key::generate()
                        .map_err(|e| key_error("P-256 key", e))?,
                ),
                kid,
            }),
            other => Err(key_error(
                "key",
                format!("{other} is not offered by the mock"),
            )),
        }
    }

    pub(super) fn jwk(&self) -> Value {
        match self {
            Self::Ed25519 { public, kid, .. } => {
                let mut value = Jwk::ed25519(*public, Some(kid.clone())).to_json_value();
                if let Value::Object(map) = &mut value {
                    map.insert("use".into(), Value::String("sig".into()));
                    map.insert("alg".into(), Value::String("EdDSA".into()));
                }
                value
            }
            Self::P256 { key, kid } => {
                let point = key.der_bytes();
                let (x, y) = if point.len() == 65 {
                    (&point[1..33], &point[33..65])
                } else {
                    (&point[0..0], &point[0..0])
                };
                json!({
                    "kty": "EC",
                    "crv": "P-256",
                    "x": URL_SAFE_NO_PAD.encode(x),
                    "y": URL_SAFE_NO_PAD.encode(y),
                    "kid": kid,
                    "use": "sig",
                    "alg": "ES256",
                })
            }
        }
    }

    /// A compact JWS over `claims`.
    pub(super) fn sign(&self, claims: &Value) -> Result<String, NetError> {
        match self {
            Self::Ed25519 { signer, .. } => signer
                .sign(claims)
                .map_err(|e| key_error("EdDSA signature", e)),
            Self::P256 { key, kid } => {
                let header = json!({"alg": "ES256", "typ": "JWT", "kid": kid});
                let input = signing_input(&header, claims)?;
                let der = key
                    .sign(input.as_bytes())
                    .map_err(|e| key_error("ES256 signature", e))?;
                let raw = der_to_raw(&der)?;
                Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(raw)))
            }
        }
    }
}

/// `base64url(header) "." base64url(claims)`.
pub(super) fn signing_input(header: &Value, claims: &Value) -> Result<String, NetError> {
    let encode = |v: &Value| -> Result<String, NetError> {
        serde_json::to_vec(v)
            .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
            .map_err(|e| key_error("JSON", e))
    };
    Ok(format!("{}.{}", encode(header)?, encode(claims)?))
}

/// DER `SEQUENCE { INTEGER r, INTEGER s }` to the 64-byte `r || s` form.
fn der_to_raw(der: &[u8]) -> Result<[u8; 64], NetError> {
    let bad = || key_error("ES256 signature", "unexpected DER layout");
    if der.len() < 8 || der[0] != 0x30 || usize::from(der[1]) != der.len() - 2 {
        return Err(bad());
    }
    let mut out = [0u8; 64];
    let mut offset = 2;
    for half in 0..2 {
        if der.get(offset) != Some(&0x02) {
            return Err(bad());
        }
        let len = usize::from(*der.get(offset + 1).ok_or_else(bad)?);
        let int = der.get(offset + 2..offset + 2 + len).ok_or_else(bad)?;
        let int = match int {
            [0, rest @ ..] => rest,
            other => other,
        };
        if int.len() > 32 {
            return Err(bad());
        }
        out[half * 32 + 32 - int.len()..half * 32 + 32].copy_from_slice(int);
        offset += 2 + len;
    }
    Ok(out)
}
