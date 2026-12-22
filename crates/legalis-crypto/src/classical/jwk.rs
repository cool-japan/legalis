//! JWK (RFC 7517 / 7518) import and export of classical keys, through the
//! one JWK parser of [`crate::jwt::Jwk`].

use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::algorithm::ClassicalKeyType;
use super::private::ClassicalPrivateKey;
use super::public::ClassicalPublicKey;
use crate::encoding::{base64url_decode, base64url_encode};
use crate::error::{CryptoError, Result};
use crate::json_strict::parse_object;
use crate::jwt::Jwk;
use crate::secret::SecretBytes;

/// Largest JWK text accepted here.
const MAX_JWK_LEN: usize = 16 * 1024;

impl ClassicalPublicKey {
    /// The public JWK: `{"crv","kty":"EC","x","y"}` or `{"e","kty":"RSA","n"}`
    /// (members in lexicographic order, no `kid` / `alg`; use
    /// [`Jwk::classical`] to add them).
    ///
    /// # Errors
    ///
    /// Never for keys this crate accepts.
    pub fn to_jwk(&self) -> Result<String> {
        let mut value = Jwk::classical(self, None, None)?.to_json_value();
        if let Value::Object(m) = &mut value {
            m.remove("use");
        }
        Ok(value.to_string())
    }

    /// Parses a public JWK (`EC` P-256 / P-384 or `RSA`). Private members
    /// are refused: use [`ClassicalPrivateKey::from_jwk`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid JSON or members;
    /// [`CryptoError::UnsupportedAlgorithm`] / [`CryptoError::Unsupported`]
    /// for another `kty` or `crv`.
    pub fn from_jwk(text: &str) -> Result<Self> {
        if text.len() > MAX_JWK_LEN {
            return Err(CryptoError::limit("JWK too long"));
        }
        Jwk::from_json(text)?.to_classical()
    }

    /// The RFC 7638 JWK thumbprint: SHA-256 over the required members in
    /// lexicographic order without whitespace.
    ///
    /// # Errors
    ///
    /// Never for keys this crate accepts.
    pub fn jwk_thumbprint(&self) -> Result<[u8; 32]> {
        // serde_json's map is ordered by key, and `to_jwk` writes only the
        // required members: exactly the RFC 7638 input.
        let text = self.to_jwk()?;
        Ok(crate::hash::sha256(text.as_bytes()).into_bytes())
    }
}

fn ec_curve(m: &Map<String, Value>) -> Result<ClassicalKeyType> {
    match (m.get("kty"), m.get("crv")) {
        (Some(Value::String(k)), Some(Value::String(c))) if k == "EC" && c == "P-256" => {
            Ok(ClassicalKeyType::EcP256)
        }
        (Some(Value::String(k)), Some(Value::String(c))) if k == "EC" && c == "P-384" => {
            Ok(ClassicalKeyType::EcP384)
        }
        (Some(Value::String(k)), _) if k == "RSA" => Err(CryptoError::unsupported(
            "RSA private JWK (import RSA private keys as PKCS#8)",
        )),
        _ => Err(CryptoError::unsupported(
            "private JWK other than EC P-256 / P-384",
        )),
    }
}

impl ClassicalPrivateKey {
    /// The private JWK, as UTF-8 bytes, members in lexicographic order: EC
    /// `{"crv","d","kty","x","y"}`; RSA (RFC 7518 §6.3.2, two primes)
    /// `{"d","dp","dq","e","kty","n","p","q","qi"}`. Handle with care.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the backend lacks the CRT values.
    pub fn to_jwk(&self) -> Result<SecretBytes> {
        if let Some(parts) = self.rsa_private_components()? {
            let mut m = Map::new();
            for (name, value) in RSA_MEMBERS.iter().zip(parts.iter()) {
                m.insert(
                    (*name).into(),
                    Value::String(base64url_encode(value.expose())),
                );
            }
            m.insert("kty".into(), Value::String("RSA".into()));
            let text = Zeroizing::new(Value::Object(m).to_string());
            return Ok(SecretBytes::from_slice(text.as_bytes()));
        }
        let scalar = self.ec_scalar().ok_or(CryptoError::Internal {
            context: "EC private scalar",
        })?;
        let public = Jwk::classical(self.public_key(), None, None)?.to_json_value();
        let Value::Object(mut m) = public else {
            return Err(CryptoError::Internal {
                context: "JWK object",
            });
        };
        m.remove("use");
        let d = Zeroizing::new(base64url_encode(scalar.expose()));
        m.insert("d".into(), Value::String(d.to_string()));
        let text = Value::Object(m).to_string();
        Ok(SecretBytes::from_vec(text.into_bytes()))
    }

    /// Parses a private JWK: EC (`d` plus the public `x`, `y`, which must
    /// match the key `d` derives) or RSA with two primes (`n`, `e`, `d`,
    /// `p`, `q`, `dp`, `dq`, `qi`, all required; the CRT values must be
    /// the ones the key derives, and the RSA policy applies).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for missing or invalid members or
    /// inconsistent values; [`CryptoError::Unsupported`] for multi-prime
    /// RSA (`oth`) and other key types.
    pub fn from_jwk(text: &str) -> Result<Self> {
        if text.len() > MAX_JWK_LEN {
            return Err(CryptoError::limit("JWK too long"));
        }
        let mut m = parse_object("JWK", text.as_bytes())?;
        if m.get("kty") == Some(&Value::String("RSA".into())) {
            return rsa_from_jwk(m);
        }
        let curve = ec_curve(&m)?;
        let d = match m.remove("d") {
            Some(Value::String(d)) => Zeroizing::new(base64url_decode(&d)?),
            _ => return Err(CryptoError::malformed("JWK", "missing member \"d\"")),
        };
        let width = if curve == ClassicalKeyType::EcP256 {
            32
        } else {
            48
        };
        if d.len() != width {
            return Err(CryptoError::malformed(
                "JWK",
                format!("member \"d\" must be {width} bytes"),
            ));
        }
        let key = Self::from_ec_scalar(curve, &d)?;
        let stated = Jwk::from_map(&m)?.to_classical()?;
        if &stated != key.public_key() {
            return Err(CryptoError::malformed(
                "JWK",
                "x and y do not match the private key",
            ));
        }
        Ok(key)
    }
}

/// The RSA private JWK members, in the order of
/// `ClassicalPrivateKey::rsa_private_components`.
const RSA_MEMBERS: [&str; 8] = ["n", "e", "d", "p", "q", "dp", "dq", "qi"];

fn rsa_from_jwk(mut m: Map<String, Value>) -> Result<ClassicalPrivateKey> {
    if m.contains_key("oth") {
        return Err(CryptoError::unsupported("multi-prime RSA private JWK"));
    }
    let mut parts: [Zeroizing<Vec<u8>>; 8] = Default::default();
    for (slot, name) in parts.iter_mut().zip(RSA_MEMBERS) {
        let value = match m.remove(name) {
            Some(Value::String(v)) => Zeroizing::new(v),
            _ => {
                return Err(CryptoError::malformed(
                    "JWK",
                    format!("missing member \"{name}\""),
                ));
            }
        };
        let bytes = Zeroizing::new(base64url_decode(&value)?);
        if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == 0) {
            return Err(CryptoError::malformed(
                "JWK",
                format!("member \"{name}\" is not a minimal unsigned integer"),
            ));
        }
        *slot = bytes;
    }
    let key = ClassicalPrivateKey::from_rsa_private_components(&parts)?;
    // Whatever public members remain (kid, alg, use, key_ops) are checked
    // by the public parser on the public half.
    m.insert("kty".into(), Value::String("RSA".into()));
    m.insert("n".into(), Value::String(base64url_encode(&parts[0])));
    m.insert("e".into(), Value::String(base64url_encode(&parts[1])));
    let stated = Jwk::from_map(&m)?.to_classical()?;
    if &stated != key.public_key() {
        return Err(CryptoError::malformed("JWK", "public members do not match"));
    }
    Ok(key)
}
