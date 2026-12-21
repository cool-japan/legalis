//! Claim validation rules (RFC 7519 §4.1).

use std::time::Duration;

use serde_json::{Map, Value};

use crate::error::{CryptoError, Result};

/// Default largest compact token accepted, in bytes.
pub const DEFAULT_MAX_TOKEN_LEN: usize = 16 * 1024;
/// Default clock-skew allowance.
pub const DEFAULT_LEEWAY: Duration = Duration::from_secs(60);

/// What a token's claims must satisfy.
///
/// Defaults: `exp` required, 60 s leeway, no issuer or audience configured
/// (so a token that carries `aud` is rejected, as RFC 7519 §4.1.3
/// requires of a recipient that does not identify itself), at most
/// [`DEFAULT_MAX_TOKEN_LEN`] bytes.
///
/// * `exp`: rejected when `now >= exp + leeway`.
/// * `nbf`: rejected when `now + leeway < nbf`.
/// * `iat`: rejected when `iat > now + leeway` (issued in the future).
/// * NumericDate values must be non-negative JSON integers.
/// * `iss`: when issuers are configured, must be a string equal to one.
/// * `aud`: a string or array of strings; when audiences are configured at
///   least one entry must equal one of them.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use legalis_crypto::jwt::Validation;
///
/// let v = Validation::new()
///     .issuer("https://issuer.example")
///     .audience("legalis-api")
///     .require_claim("sub")
///     .leeway(Duration::from_secs(5))
///     .max_token_len(8192);
/// assert_eq!(v.max_token_len_value(), 8192);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validation {
    issuers: Vec<String>,
    audiences: Vec<String>,
    required: Vec<String>,
    leeway: Duration,
    max_token_len: usize,
    require_exp: bool,
    typ: Option<String>,
}

impl Default for Validation {
    fn default() -> Self {
        Self {
            issuers: Vec::new(),
            audiences: Vec::new(),
            required: Vec::new(),
            leeway: DEFAULT_LEEWAY,
            max_token_len: DEFAULT_MAX_TOKEN_LEN,
            require_exp: true,
            typ: None,
        }
    }
}

impl Validation {
    /// The defaults described on the type.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Accepts `iss` equal to `issuer` (call again to accept several).
    #[must_use]
    pub fn issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuers.push(issuer.into());
        self
    }

    /// Identifies this recipient as `audience` (call again for several).
    #[must_use]
    pub fn audience(mut self, audience: impl Into<String>) -> Self {
        self.audiences.push(audience.into());
        self
    }

    /// Requires the claim `name` to be present.
    #[must_use]
    pub fn require_claim(mut self, name: impl Into<String>) -> Self {
        self.required.push(name.into());
        self
    }

    /// Clock-skew allowance for `exp`, `nbf` and `iat`.
    #[must_use]
    pub fn leeway(mut self, leeway: Duration) -> Self {
        self.leeway = leeway;
        self
    }

    /// Largest compact token accepted, in bytes; checked before decoding.
    #[must_use]
    pub fn max_token_len(mut self, bytes: usize) -> Self {
        self.max_token_len = bytes;
        self
    }

    /// Whether `exp` must be present (default `true`).
    #[must_use]
    pub fn require_exp(mut self, required: bool) -> Self {
        self.require_exp = required;
        self
    }

    /// Requires the `typ` header to equal `typ` (compared
    /// case-insensitively, RFC 7515 §4.1.9).
    #[must_use]
    pub fn typ(mut self, typ: impl Into<String>) -> Self {
        self.typ = Some(typ.into());
        self
    }

    /// The configured token-size limit.
    #[must_use]
    pub fn max_token_len_value(&self) -> usize {
        self.max_token_len
    }

    pub(crate) fn check_typ(&self, header: &Map<String, Value>) -> Result<()> {
        let Some(expected) = &self.typ else {
            return Ok(());
        };
        match header.get("typ") {
            Some(Value::String(t)) if t.eq_ignore_ascii_case(expected) => Ok(()),
            _ => Err(CryptoError::malformed("JWS header", "unexpected typ")),
        }
    }

    pub(crate) fn check_claims(&self, claims: &Map<String, Value>, now: u64) -> Result<()> {
        let leeway = self.leeway.as_secs();
        if let Some(exp) = numeric_date(claims, "exp")? {
            if now >= exp.saturating_add(leeway) {
                return Err(rejected("exp", "token has expired"));
            }
        } else if self.require_exp {
            return Err(rejected("exp", "missing"));
        }
        if let Some(nbf) = numeric_date(claims, "nbf")?
            && now.saturating_add(leeway) < nbf
        {
            return Err(rejected("nbf", "token is not yet valid"));
        }
        if let Some(iat) = numeric_date(claims, "iat")?
            && iat > now.saturating_add(leeway)
        {
            return Err(rejected("iat", "issued in the future"));
        }
        match claims.get("iss") {
            None if !self.issuers.is_empty() => return Err(rejected("iss", "missing")),
            Some(Value::String(iss))
                if !self.issuers.is_empty() && !self.issuers.iter().any(|i| i == iss) =>
            {
                return Err(rejected("iss", "unexpected issuer"));
            }
            None | Some(Value::String(_)) => {}
            Some(_) => return Err(rejected("iss", "not a string")),
        }
        self.check_audience(claims)?;
        for name in &self.required {
            if !claims.contains_key(name) {
                return Err(rejected(
                    "required",
                    format!("missing required claim {name:?}"),
                ));
            }
        }
        Ok(())
    }

    fn check_audience(&self, claims: &Map<String, Value>) -> Result<()> {
        let values: Vec<&str> = match claims.get("aud") {
            None if self.audiences.is_empty() => return Ok(()),
            None => return Err(rejected("aud", "missing")),
            Some(Value::String(a)) => vec![a.as_str()],
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| rejected("aud", "array entries must be strings"))
                })
                .collect::<Result<_>>()?,
            Some(_) => return Err(rejected("aud", "not a string or array")),
        };
        if self.audiences.is_empty() {
            return Err(rejected(
                "aud",
                "token names an audience but none is configured",
            ));
        }
        if values.iter().any(|v| self.audiences.iter().any(|a| a == v)) {
            Ok(())
        } else {
            Err(rejected("aud", "this recipient is not an audience"))
        }
    }
}

fn rejected(claim: &'static str, reason: impl Into<std::borrow::Cow<'static, str>>) -> CryptoError {
    CryptoError::ClaimRejected {
        claim,
        reason: reason.into(),
    }
}

fn numeric_date(claims: &Map<String, Value>, name: &'static str) -> Result<Option<u64>> {
    match claims.get(name) {
        None => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| rejected(name, "NumericDate must be a non-negative integer")),
        Some(_) => Err(rejected(name, "NumericDate must be a number")),
    }
}
