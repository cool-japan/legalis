//! ID-token verification (OpenID Connect Core §3.1.3.7) over
//! `legalis_crypto::jwt`, and the JWKS cache with rate-limited refetching
//! on key rotation.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use legalis_crypto::CryptoError;
use legalis_crypto::jwt::{
    Clock as JwtClock, JwkSet, JwsAlgorithm, JwtVerifier, MAX_JWKS_LEN, Validation,
};
use serde_json::Value;

use super::error::OidcError;
use super::pkce::constant_time_eq;
use super::tokens::IdTokenClaims;
use crate::error::NetError;
use crate::http::{Clock, HttpClient, Request};

/// Adapts the HTTP layer's clock to the JWT verifier's, so one injected
/// clock drives both claim checks and JWKS caching.
#[derive(Debug)]
struct WallClock(Arc<dyn Clock>);

impl JwtClock for WallClock {
    fn now(&self) -> u64 {
        self.0
            .wall_time()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

#[derive(Debug, Default)]
struct JwksState {
    set: Option<JwkSet>,
    fetched_at: Option<Instant>,
    last_forced: Option<Instant>,
}

/// The provider's key set, fetched lazily, kept for `max_age`, and
/// refetched early at most once per `refetch_interval` when a token names
/// an unknown key.
#[derive(Debug)]
pub(crate) struct JwksCache {
    uri: String,
    max_age: Duration,
    refetch_interval: Duration,
    state: Mutex<JwksState>,
}

impl JwksCache {
    pub(crate) fn new(uri: String, max_age: Duration, refetch_interval: Duration) -> Self {
        Self {
            uri,
            max_age,
            refetch_interval,
            state: Mutex::new(JwksState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, JwksState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn fetch(&self, http: &HttpClient) -> Result<JwkSet, NetError> {
        let request = Request::get(&self.uri)?
            .header("accept", "application/json")?
            .max_response_bytes(MAX_JWKS_LEN as u64);
        let response = http.send(request).await?;
        let text = response.text()?;
        let set = JwkSet::from_json(&text).map_err(|source| OidcError::Jwks { source })?;
        let mut state = self.lock();
        state.set = Some(set.clone());
        state.fetched_at = Some(http.clock().now());
        Ok(set)
    }

    /// The cached set, fetched when absent or older than `max_age`.
    pub(crate) async fn current(&self, http: &HttpClient) -> Result<JwkSet, NetError> {
        let now = http.clock().now();
        let cached = {
            let state = self.lock();
            match (&state.set, state.fetched_at) {
                (Some(set), Some(at)) if now.saturating_duration_since(at) < self.max_age => {
                    Some(set.clone())
                }
                _ => None,
            }
        };
        match cached {
            Some(set) => Ok(set),
            None => self.fetch(http).await,
        }
    }

    /// Refetch now unless a forced refetch happened within
    /// `refetch_interval`; `None` when rate-limited.
    pub(crate) async fn refresh(&self, http: &HttpClient) -> Result<Option<JwkSet>, NetError> {
        let now = http.clock().now();
        {
            let mut state = self.lock();
            if state
                .last_forced
                .is_some_and(|at| now.saturating_duration_since(at) < self.refetch_interval)
            {
                return Ok(None);
            }
            state.last_forced = Some(now);
        }
        self.fetch(http).await.map(Some)
    }
}

/// What a verified ID token must satisfy beyond its signature.
pub(crate) struct Expectations<'a> {
    pub(crate) issuer: &'a str,
    pub(crate) client_id: &'a str,
    pub(crate) trusted_audiences: &'a [String],
    pub(crate) allowed: &'a [JwsAlgorithm],
    pub(crate) leeway: Duration,
    pub(crate) nonce: Option<&'a str>,
    pub(crate) access_token: Option<&'a str>,
    pub(crate) subject: Option<&'a str>,
}

fn rejected(reason: impl Into<String>) -> NetError {
    OidcError::IdTokenRejected {
        reason: reason.into(),
    }
    .into()
}

fn map_crypto(error: CryptoError) -> NetError {
    if error.is_claim_rejected() {
        OidcError::IdTokenClaims { source: error }.into()
    } else {
        OidcError::IdTokenSignature { source: error }.into()
    }
}

/// The `alg` header of a compact JWS, without verifying anything.
fn header_algorithm(token: &str) -> Option<JwsAlgorithm> {
    let header = token.split('.').next()?;
    let bytes = URL_SAFE_NO_PAD.decode(header).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.get("alg")?.as_str()?.parse().ok()
}

fn verify_with(
    set: &JwkSet,
    token: &str,
    expect: &Expectations<'_>,
    clock: &Arc<dyn Clock>,
) -> Result<legalis_crypto::jwt::VerifiedToken, CryptoError> {
    let validation = Validation::new()
        .issuer(expect.issuer)
        .audience(expect.client_id)
        .require_claim("sub")
        .require_claim("iat")
        .leeway(expect.leeway);
    let validation = expect
        .trusted_audiences
        .iter()
        .fold(validation, |v, a| v.audience(a.clone()));
    JwtVerifier::new(validation)
        .with_clock(Arc::new(WallClock(clock.clone())))
        .with_jwk_set(set, expect.allowed)?
        .verify(token)
}

/// Verify `token` against the provider's keys and `expect`.
pub(crate) async fn verify_id_token(
    cache: &JwksCache,
    http: &HttpClient,
    token: &str,
    expect: &Expectations<'_>,
) -> Result<IdTokenClaims, NetError> {
    let clock = http.clock().clone();
    let set = cache.current(http).await?;
    let verified = match verify_with(&set, token, expect, &clock) {
        Ok(verified) => verified,
        Err(error)
            if error.is_key_not_found()
                && header_algorithm(token).is_some_and(|alg| expect.allowed.contains(&alg)) =>
        {
            // The token names a key we do not have: the provider may have
            // rotated. Refetch once (rate-limited); a bad signature with a
            // known key never gets here.
            match cache.refresh(http).await? {
                Some(fresh) => verify_with(&fresh, token, expect, &clock).map_err(map_crypto)?,
                None => return Err(map_crypto(error)),
            }
        }
        Err(error) => return Err(map_crypto(error)),
    };
    check_claims(verified, expect)
}

fn check_claims(
    verified: legalis_crypto::jwt::VerifiedToken,
    expect: &Expectations<'_>,
) -> Result<IdTokenClaims, NetError> {
    let claims = verified.claims();
    let subject = match claims.get("sub") {
        Some(Value::String(sub)) if !sub.is_empty() => sub.clone(),
        _ => return Err(rejected("sub must be a non-empty string")),
    };
    // Audience rules (Core §3.1.3.7 steps 3 to 5): every audience must be
    // the client or trusted; several audiences require azp; azp, when
    // present, must be the client.
    let audiences: Vec<&str> = match claims.get("aud") {
        Some(Value::String(aud)) => vec![aud.as_str()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => return Err(rejected("aud must be a string or an array of strings")),
    };
    if !audiences.contains(&expect.client_id) {
        return Err(rejected("aud does not contain the client id"));
    }
    if let Some(untrusted) = audiences
        .iter()
        .find(|a| **a != expect.client_id && !expect.trusted_audiences.iter().any(|t| t == *a))
    {
        return Err(rejected(format!("untrusted audience {untrusted:?}")));
    }
    let azp = match claims.get("azp") {
        None => None,
        Some(Value::String(azp)) => Some(azp.as_str()),
        Some(_) => return Err(rejected("azp must be a string")),
    };
    if audiences.len() > 1 && azp.is_none() {
        return Err(rejected("azp is required when aud has several entries"));
    }
    if azp.is_some_and(|azp| azp != expect.client_id) {
        return Err(rejected("azp is not the client id"));
    }
    if let Some(expected_nonce) = expect.nonce {
        match claims.get("nonce") {
            Some(Value::String(nonce))
                if constant_time_eq(nonce.as_bytes(), expected_nonce.as_bytes()) => {}
            _ => return Err(OidcError::NonceMismatch.into()),
        }
    }
    if let (Some(access_token), Some(at_hash)) = (expect.access_token, claims.get("at_hash")) {
        let expected = token_hash(verified.algorithm(), access_token);
        let matches = at_hash
            .as_str()
            .is_some_and(|h| constant_time_eq(h.as_bytes(), expected.as_bytes()));
        if !matches {
            return Err(OidcError::AtHashMismatch.into());
        }
    }
    if let Some(previous) = expect.subject
        && previous != subject
    {
        return Err(rejected("sub differs from the original ID token"));
    }
    Ok(IdTokenClaims {
        claims: claims.clone(),
        subject,
        issuer: expect.issuer.to_string(),
        algorithm: verified.algorithm(),
        key_id: verified.kid().map(str::to_string),
    })
}

/// `at_hash` / `c_hash`: the left half of the hash the signature algorithm
/// uses, base64url-encoded (Core §3.1.3.6), by the rule of
/// `legalis_crypto::jwt::JwsAlgorithm::oidc_token_hash`: SHA-256 for the
/// `*256` algorithms, SHA-384 for `RS384` / `PS384` / `ES384`, SHA-512 for
/// `RS512` / `PS512`, and SHA-512 for EdDSA (Ed25519), following the OpenID
/// Connect working group's resolution (bitbucket.org/openid/connect issue
/// 1125). Every algorithm the ID-token verifier accepts has a rule.
pub(crate) fn token_hash(alg: JwsAlgorithm, token: &str) -> String {
    alg.oidc_token_hash(token.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_hash_of_the_core_spec_example() {
        // OpenID Connect Core 1.0, Appendix A.3 (RS256): access token
        // "jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y" has at_hash
        // "77QmUPtjPfzWtF2AnpK9RQ".
        let hash = token_hash(
            JwsAlgorithm::Rs256,
            "jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y",
        );
        assert_eq!(hash, "77QmUPtjPfzWtF2AnpK9RQ");
    }

    /// Regression: `ES384`, `RS384`, `PS384`, `RS512` and `PS512` ID tokens
    /// were refused with "no token hash rule" although the verifier
    /// accepts those algorithms. The expected values are computed known
    /// answers, independent of this crate (Python `hashlib`):
    /// `base64url(H(token)[..len/2])` for the Core A.3 access token.
    #[test]
    fn regression_token_hash_covers_every_accepted_algorithm() {
        let token = "jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y";
        let sha256 = "77QmUPtjPfzWtF2AnpK9RQ";
        let sha384 = "jtAeDp945y1dDqU3nkIVGNZP1HjH_MFs";
        let sha512 = "q7nS86GgvvFaZkzALLWqJYaJIKw2wCDAVfCAsm5CrBM";
        for (alg, expected) in [
            (JwsAlgorithm::Hs256, sha256),
            (JwsAlgorithm::Rs256, sha256),
            (JwsAlgorithm::Ps256, sha256),
            (JwsAlgorithm::Es256, sha256),
            (JwsAlgorithm::Rs384, sha384),
            (JwsAlgorithm::Ps384, sha384),
            (JwsAlgorithm::Es384, sha384),
            (JwsAlgorithm::Rs512, sha512),
            (JwsAlgorithm::Ps512, sha512),
            (JwsAlgorithm::EdDsa, sha512),
        ] {
            assert_eq!(token_hash(alg, token), expected, "{alg}");
        }
    }
}
