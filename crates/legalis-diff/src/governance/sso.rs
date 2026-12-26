//! Single sign-on (SSO): OpenID Connect and SAML 2.0.
//!
//! [`OidcSignIn`] and `SamlSignIn` (feature `saml`) sign users in with a real
//! identity provider (IdP). Both begin with a URL to send the browser to and
//! complete with what the IdP sends back; the result is an [`SsoSession`] with
//! the [`Principal`] that the IdP vouches for.
//!
//! [`SsoProvider`] is something else: it validates the tokens of this module,
//! [`SamlAssertion`] and [`OidcIdToken`], which carry an HMAC-SHA256 over every
//! field. [`InMemoryIdentityProvider`] *issues* them for registered users and
//! *validates* them, for one application that shares a secret with itself. They
//! are not the JWT or XML of the protocols, and no real IdP issues them.
//!
//! # Example
//!
//! ```
//! use chrono::{Duration, Utc};
//! use legalis_diff::governance::sso::{InMemoryIdentityProvider, SsoProvider, SsoToken};
//!
//! let mut idp = InMemoryIdentityProvider::new("https://idp.example", "legalis-diff", b"shared-secret");
//! idp.register_user("alice", "Alice Counsel", Some("alice@example.com"), ["legal-editors"]);
//!
//! let now = Utc::now();
//! let token = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
//! let session = idp.validate(&SsoToken::Oidc(token), now).unwrap();
//! assert_eq!(session.principal.subject, "alice");
//! assert!(session.principal.is_in_group("legal-editors"));
//! ```

use crate::crypto_contexts::{SSO_SESSION, SSO_TOKEN};
use crate::governance::{Principal, sha256_hex};
use crate::{DiffError, DiffResult};
use chrono::{DateTime, Duration, Utc};
use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod login;

#[cfg(feature = "saml")]
pub use login::SamlSignIn;
pub use login::{AttributeNames, OidcSignIn};

/// The SSO protocol a token was issued under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SsoProtocol {
    /// SAML 2.0 assertion.
    Saml2,
    /// OpenID Connect ID token.
    Oidc,
}

impl std::fmt::Display for SsoProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saml2 => f.write_str("SAML2"),
            Self::Oidc => f.write_str("OIDC"),
        }
    }
}

/// Start of a signature of this version. A signature of 0.1.6 has no prefix:
/// it covered a text that did not separate its fields, so a token could be
/// read as another one, and it is refused.
const SIGNATURE_PREFIX: &str = "v2:";

/// What a MAC covers: the purpose, the protocol and every field of the token
/// with an empty signature, as canonical JSON (RFC 8785).
fn mac_message<T: Serialize>(
    context: &str,
    protocol: SsoProtocol,
    unsigned: &T,
) -> DiffResult<Vec<u8>> {
    Ok(legalis_crypto::canonical::to_canonical_bytes(&(
        context, protocol, unsigned,
    ))?)
}

fn sign_token<T: Serialize>(
    secret: &[u8],
    protocol: SsoProtocol,
    unsigned: &T,
) -> DiffResult<String> {
    let message = mac_message(SSO_TOKEN, protocol, unsigned)?;
    let tag = hmac_sha256(secret, &message)?;
    Ok(format!("{SIGNATURE_PREFIX}{}", hex_encode(tag.as_ref())))
}

/// Checks a token and returns the identifier of its session.
fn verify_token<T: Serialize>(
    secret: &[u8],
    protocol: SsoProtocol,
    unsigned: &T,
    signature: &str,
) -> DiffResult<String> {
    let failed = |reason: &str| {
        DiffError::AuthenticationFailed(format!(
            "{protocol} signature verification failed: {reason}"
        ))
    };
    let tag = signature.strip_prefix(SIGNATURE_PREFIX).ok_or_else(|| {
        failed("not a token of this version; tokens issued by 0.1.6 have to be issued again")
    })?;
    let tag = hex_decode(tag).map_err(|_| failed("malformed signature"))?;
    let message = mac_message(SSO_TOKEN, protocol, unsigned)?;
    // Compares in constant time and refuses an empty secret.
    verify_hmac_sha256(secret, &message, &tag).map_err(|err| failed(&err.to_string()))?;
    let session = mac_message(SSO_SESSION, protocol, unsigned)?;
    Ok(hex_encode(hmac_sha256(secret, &session)?.as_ref()))
}

/// An assertion of [`InMemoryIdentityProvider`], with the fields of a SAML 2.0
/// one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamlAssertion {
    /// The asserting IdP (`Issuer`).
    pub issuer: String,
    /// The authenticated subject (`NameID`).
    pub subject: String,
    /// The intended SP (`AudienceRestriction`).
    pub audience: String,
    /// `Conditions/@NotBefore`.
    pub not_before: DateTime<Utc>,
    /// `Conditions/@NotOnOrAfter`.
    pub not_on_or_after: DateTime<Utc>,
    /// Opaque session index linking the assertion to the IdP session.
    pub session_index: String,
    /// Multi-valued attribute statements (e.g. `groups`, `mail`, `displayName`).
    pub attributes: BTreeMap<String, Vec<String>>,
    /// HMAC-SHA256 over every other field: `v2:` and the hex digits.
    pub signature: String,
}

impl SamlAssertion {
    fn unsigned(&self) -> Self {
        Self {
            signature: String::new(),
            ..self.clone()
        }
    }
}

/// An ID token of [`InMemoryIdentityProvider`], with the claims of an OpenID
/// Connect one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcIdToken {
    /// `iss` — issuer identifier.
    pub iss: String,
    /// `sub` — subject identifier.
    pub sub: String,
    /// `aud` — audience (the client/SP id).
    pub aud: String,
    /// `exp` — expiry.
    pub exp: DateTime<Utc>,
    /// `iat` — issued-at.
    pub iat: DateTime<Utc>,
    /// `nbf` — not-before (optional).
    pub nbf: Option<DateTime<Utc>>,
    /// `name` claim.
    pub name: Option<String>,
    /// `email` claim.
    pub email: Option<String>,
    /// `groups` claim.
    pub groups: Vec<String>,
    /// Additional string claims.
    pub extra: BTreeMap<String, String>,
    /// HMAC-SHA256 over every other field: `v2:` and the hex digits.
    pub signature: String,
}

impl OidcIdToken {
    fn unsigned(&self) -> Self {
        Self {
            signature: String::new(),
            ..self.clone()
        }
    }
}

/// A token for [`SsoProvider::validate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SsoToken {
    /// A SAML 2.0 assertion.
    Saml(SamlAssertion),
    /// An OIDC ID token.
    Oidc(OidcIdToken),
}

impl SsoToken {
    /// The protocol of this token.
    pub fn protocol(&self) -> SsoProtocol {
        match self {
            Self::Saml(_) => SsoProtocol::Saml2,
            Self::Oidc(_) => SsoProtocol::Oidc,
        }
    }
}

/// An authenticated SSO session created after successful token validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoSession {
    /// Session identifier, a secret of the user: random after a sign-in with
    /// [`OidcSignIn`] or `SamlSignIn`; from [`InMemoryIdentityProvider`] a MAC
    /// of the validated token, so nobody without the shared secret can compute
    /// it from the token.
    pub session_id: String,
    /// The protocol the originating token used.
    pub protocol: SsoProtocol,
    /// The authenticated principal.
    pub principal: Principal,
    /// When the session was established.
    pub established_at: DateTime<Utc>,
    /// When the session expires: with the ID token or the assertion, or when
    /// the SAML identity provider ends its own session.
    pub expires_at: DateTime<Utc>,
}

impl SsoSession {
    /// Returns `true` if the session is still active at `now`.
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        now < self.expires_at
    }
}

/// Validates the tokens of this module.
///
/// [`InMemoryIdentityProvider`] implements it with a shared secret.
pub trait SsoProvider {
    /// Validates `token` at time `now`, returning the established session.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::AuthenticationFailed`] if the signature, issuer,
    /// audience or validity window check fails.
    fn validate(&self, token: &SsoToken, now: DateTime<Utc>) -> DiffResult<SsoSession>;

    /// The issuer identifier this provider trusts.
    fn issuer(&self) -> &str;
}

/// A registered IdP user (the IdP's view of an account).
#[derive(Debug, Clone)]
struct IdpUser {
    display_name: String,
    email: Option<String>,
    groups: Vec<String>,
    attributes: BTreeMap<String, String>,
}

/// A pure-Rust in-memory identity provider.
///
/// Acts as both IdP (it can [`issue_saml`](Self::issue_saml) /
/// [`issue_oidc`](Self::issue_oidc) tokens for registered users) and SP (it
/// implements [`SsoProvider::validate`]). Tokens are signed/verified with a
/// shared secret using HMAC-SHA256. A provider with an empty secret neither
/// issues nor accepts a token.
#[derive(Clone)]
pub struct InMemoryIdentityProvider {
    issuer: String,
    audience: String,
    secret: Vec<u8>,
    clock_skew_seconds: i64,
    users: BTreeMap<String, IdpUser>,
}

impl std::fmt::Debug for InMemoryIdentityProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryIdentityProvider")
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("secret", &legalis_net::redact::REDACTED)
            .field("clock_skew_seconds", &self.clock_skew_seconds)
            .field("users", &self.users.len())
            .finish()
    }
}

impl InMemoryIdentityProvider {
    /// Creates a provider for the given issuer/audience pair and shared secret.
    pub fn new(issuer: impl Into<String>, audience: impl Into<String>, secret: &[u8]) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            secret: secret.to_vec(),
            clock_skew_seconds: 60,
            users: BTreeMap::new(),
        }
    }

    /// Sets the tolerated clock skew (seconds) for validity-window checks.
    #[must_use]
    pub fn with_clock_skew_seconds(mut self, seconds: i64) -> Self {
        self.clock_skew_seconds = seconds.max(0);
        self
    }

    /// Registers (or replaces) a user known to the IdP.
    pub fn register_user<I, S>(
        &mut self,
        subject: impl Into<String>,
        display_name: impl Into<String>,
        email: Option<&str>,
        groups: I,
    ) where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.users.insert(
            subject.into(),
            IdpUser {
                display_name: display_name.into(),
                email: email.map(str::to_string),
                groups: groups.into_iter().map(Into::into).collect(),
                attributes: BTreeMap::new(),
            },
        );
    }

    /// Adds an attribute to a registered user (no-op if unknown).
    pub fn set_user_attribute(
        &mut self,
        subject: &str,
        key: impl Into<String>,
        value: impl Into<String>,
    ) {
        if let Some(user) = self.users.get_mut(subject) {
            user.attributes.insert(key.into(), value.into());
        }
    }

    /// Issues a signed SAML assertion for a registered user.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::AuthenticationFailed`] if the subject is unknown,
    /// and an error if the shared secret is empty or the validity ends outside
    /// the range of dates.
    pub fn issue_saml(
        &self,
        subject: &str,
        validity: Duration,
        now: DateTime<Utc>,
    ) -> DiffResult<SamlAssertion> {
        let user = self.user(subject)?;
        let mut attributes: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if !user.groups.is_empty() {
            attributes.insert("groups".to_string(), user.groups.clone());
        }
        if let Some(email) = &user.email {
            attributes.insert("mail".to_string(), vec![email.clone()]);
        }
        attributes.insert("displayName".to_string(), vec![user.display_name.clone()]);
        for (k, v) in &user.attributes {
            attributes.insert(k.clone(), vec![v.clone()]);
        }
        let mut assertion = SamlAssertion {
            issuer: self.issuer.clone(),
            subject: subject.to_string(),
            audience: self.audience.clone(),
            not_before: now,
            not_on_or_after: end_of(now, validity)?,
            session_index: sha256_hex(format!("{subject}:{}", now.timestamp()).as_bytes()),
            attributes,
            signature: String::new(),
        };
        assertion.signature = sign_token(&self.secret, SsoProtocol::Saml2, &assertion)?;
        Ok(assertion)
    }

    /// Issues a signed OIDC ID token for a registered user.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::AuthenticationFailed`] if the subject is unknown,
    /// and an error if the shared secret is empty or the validity ends outside
    /// the range of dates.
    pub fn issue_oidc(
        &self,
        subject: &str,
        validity: Duration,
        now: DateTime<Utc>,
    ) -> DiffResult<OidcIdToken> {
        let user = self.user(subject)?;
        let mut token = OidcIdToken {
            iss: self.issuer.clone(),
            sub: subject.to_string(),
            aud: self.audience.clone(),
            exp: end_of(now, validity)?,
            iat: now,
            nbf: Some(now),
            name: Some(user.display_name.clone()),
            email: user.email.clone(),
            groups: user.groups.clone(),
            extra: user.attributes.clone(),
            signature: String::new(),
        };
        token.signature = sign_token(&self.secret, SsoProtocol::Oidc, &token)?;
        Ok(token)
    }

    fn user(&self, subject: &str) -> DiffResult<&IdpUser> {
        self.users
            .get(subject)
            .ok_or_else(|| DiffError::AuthenticationFailed(format!("unknown subject '{subject}'")))
    }

    fn check_window(
        &self,
        not_before: DateTime<Utc>,
        not_after: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> DiffResult<()> {
        // A skew beyond the range of dates tolerates every date.
        let skew = Duration::try_seconds(self.clock_skew_seconds).unwrap_or(Duration::MAX);
        let latest = now
            .checked_add_signed(skew)
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let earliest = now
            .checked_sub_signed(skew)
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        if latest < not_before {
            return Err(DiffError::AuthenticationFailed(
                "token is not yet valid (not_before in the future)".to_string(),
            ));
        }
        if earliest >= not_after {
            return Err(DiffError::AuthenticationFailed(
                "token has expired".to_string(),
            ));
        }
        Ok(())
    }

    fn validate_saml(&self, a: &SamlAssertion, now: DateTime<Utc>) -> DiffResult<SsoSession> {
        if a.issuer != self.issuer {
            return Err(DiffError::AuthenticationFailed(format!(
                "unexpected issuer '{}' (expected '{}')",
                a.issuer, self.issuer
            )));
        }
        if a.audience != self.audience {
            return Err(DiffError::AuthenticationFailed(format!(
                "audience '{}' does not match '{}'",
                a.audience, self.audience
            )));
        }
        let session_id = verify_token(
            &self.secret,
            SsoProtocol::Saml2,
            &a.unsigned(),
            &a.signature,
        )?;
        self.check_window(a.not_before, a.not_on_or_after, now)?;

        let mut principal = Principal::new(&a.subject);
        if let Some(names) = a.attributes.get("displayName").and_then(|v| v.first()) {
            principal.display_name = names.clone();
        }
        if let Some(mail) = a.attributes.get("mail").and_then(|v| v.first()) {
            principal.email = Some(mail.clone());
        }
        if let Some(groups) = a.attributes.get("groups") {
            principal.groups = groups.clone();
        }
        for (k, v) in &a.attributes {
            if k == "displayName" || k == "mail" || k == "groups" {
                continue;
            }
            if let Some(first) = v.first() {
                principal.attributes.insert(k.clone(), first.clone());
            }
        }
        Ok(SsoSession {
            session_id,
            protocol: SsoProtocol::Saml2,
            principal,
            established_at: now,
            expires_at: a.not_on_or_after,
        })
    }

    fn validate_oidc(&self, t: &OidcIdToken, now: DateTime<Utc>) -> DiffResult<SsoSession> {
        if t.iss != self.issuer {
            return Err(DiffError::AuthenticationFailed(format!(
                "unexpected issuer '{}' (expected '{}')",
                t.iss, self.issuer
            )));
        }
        if t.aud != self.audience {
            return Err(DiffError::AuthenticationFailed(format!(
                "audience '{}' does not match '{}'",
                t.aud, self.audience
            )));
        }
        let session_id =
            verify_token(&self.secret, SsoProtocol::Oidc, &t.unsigned(), &t.signature)?;
        let not_before = t.nbf.unwrap_or(t.iat);
        self.check_window(not_before, t.exp, now)?;

        let mut principal = Principal::new(&t.sub);
        if let Some(name) = &t.name {
            principal.display_name = name.clone();
        }
        principal.email = t.email.clone();
        principal.groups = t.groups.clone();
        principal.attributes = t.extra.clone();
        Ok(SsoSession {
            session_id,
            protocol: SsoProtocol::Oidc,
            principal,
            established_at: now,
            expires_at: t.exp,
        })
    }
}

fn end_of(now: DateTime<Utc>, validity: Duration) -> DiffResult<DateTime<Utc>> {
    now.checked_add_signed(validity).ok_or_else(|| {
        DiffError::InvalidComparison("the validity ends outside the range of dates".to_string())
    })
}

impl SsoProvider for InMemoryIdentityProvider {
    fn validate(&self, token: &SsoToken, now: DateTime<Utc>) -> DiffResult<SsoSession> {
        match token {
            SsoToken::Saml(a) => self.validate_saml(a, now),
            SsoToken::Oidc(t) => self.validate_oidc(t, now),
        }
    }

    fn issuer(&self) -> &str {
        &self.issuer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> InMemoryIdentityProvider {
        let mut idp =
            InMemoryIdentityProvider::new("https://idp.example", "legalis-diff", b"top-secret-key");
        idp.register_user(
            "alice",
            "Alice Counsel",
            Some("alice@example.com"),
            ["legal-editors", "reviewers"],
        );
        idp.set_user_attribute("alice", "department", "legal");
        idp
    }

    #[test]
    fn an_empty_secret_issues_and_accepts_nothing() {
        let mut idp = InMemoryIdentityProvider::new("i", "a", b"");
        idp.register_user("alice", "Alice", None, ["all"]);
        let now = DateTime::UNIX_EPOCH;
        assert!(idp.issue_oidc("alice", Duration::hours(1), now).is_err());
        assert!(idp.issue_saml("alice", Duration::hours(1), now).is_err());
        let mut token = provider()
            .issue_oidc("alice", Duration::hours(1), now)
            .unwrap();
        (token.iss, token.aud) = ("i".into(), "a".into());
        assert!(idp.validate(&SsoToken::Oidc(token), now).is_err());
    }

    #[test]
    fn dates_at_the_end_of_the_range_do_not_panic() {
        let idp = provider().with_clock_skew_seconds(i64::MAX);
        let now = DateTime::<Utc>::MAX_UTC;
        assert!(idp.issue_oidc("alice", Duration::hours(1), now).is_err());
        let token = idp
            .issue_oidc("alice", Duration::hours(1), DateTime::UNIX_EPOCH)
            .unwrap();
        assert!(idp.validate(&SsoToken::Oidc(token), now).is_ok());
    }

    #[test]
    fn a_saml_signature_is_none_for_oidc() {
        let idp = provider();
        let now = DateTime::UNIX_EPOCH;
        let saml = idp.issue_saml("alice", Duration::hours(1), now).unwrap();
        let mut oidc = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
        oidc.signature = saml.signature;
        assert!(idp.validate(&SsoToken::Oidc(oidc), now).is_err());
    }

    #[test]
    fn test_oidc_issue_and_validate() {
        let idp = provider();
        let now = Utc::now();
        let token = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
        let session = idp.validate(&SsoToken::Oidc(token), now).unwrap();
        assert_eq!(session.protocol, SsoProtocol::Oidc);
        assert_eq!(session.principal.subject, "alice");
        assert_eq!(session.principal.display_name, "Alice Counsel");
        assert!(session.principal.is_in_group("legal-editors"));
        assert_eq!(
            session
                .principal
                .attributes
                .get("department")
                .map(String::as_str),
            Some("legal")
        );
        assert!(session.is_active(now));
    }

    #[test]
    fn test_saml_issue_and_validate() {
        let idp = provider();
        let now = Utc::now();
        let assertion = idp.issue_saml("alice", Duration::hours(2), now).unwrap();
        let session = idp.validate(&SsoToken::Saml(assertion), now).unwrap();
        assert_eq!(session.protocol, SsoProtocol::Saml2);
        assert_eq!(
            session.principal.email.as_deref(),
            Some("alice@example.com")
        );
        assert!(session.principal.is_in_group("reviewers"));
    }

    #[test]
    fn test_expired_token_rejected() {
        let idp = provider();
        let now = Utc::now();
        let token = idp.issue_oidc("alice", Duration::minutes(5), now).unwrap();
        let later = now + Duration::hours(1);
        let result = idp.validate(&SsoToken::Oidc(token), later);
        assert!(matches!(result, Err(DiffError::AuthenticationFailed(_))));
    }

    #[test]
    fn test_tampered_signature_rejected() {
        let idp = provider();
        let now = Utc::now();
        let mut token = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
        token.email = Some("attacker@evil.example".to_string()); // tamper after signing
        let result = idp.validate(&SsoToken::Oidc(token), now);
        assert!(matches!(result, Err(DiffError::AuthenticationFailed(_))));
    }

    #[test]
    fn test_wrong_audience_rejected() {
        let idp = provider();
        let other = InMemoryIdentityProvider::new(
            "https://idp.example",
            "different-app",
            b"top-secret-key",
        );
        let now = Utc::now();
        let token = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
        let result = other.validate(&SsoToken::Oidc(token), now);
        assert!(matches!(result, Err(DiffError::AuthenticationFailed(_))));
    }

    #[test]
    fn test_wrong_secret_rejected() {
        let idp = provider();
        let now = Utc::now();
        let token = idp.issue_oidc("alice", Duration::hours(1), now).unwrap();
        let imposter =
            InMemoryIdentityProvider::new("https://idp.example", "legalis-diff", b"other-secret");
        let result = imposter.validate(&SsoToken::Oidc(token), now);
        assert!(matches!(result, Err(DiffError::AuthenticationFailed(_))));
    }

    #[test]
    fn test_unknown_subject_cannot_issue() {
        let idp = provider();
        let result = idp.issue_oidc("mallory", Duration::hours(1), Utc::now());
        assert!(matches!(result, Err(DiffError::AuthenticationFailed(_))));
    }

    #[test]
    fn test_clock_skew_tolerance() {
        let idp = provider().with_clock_skew_seconds(120);
        let now = Utc::now();
        let token = idp.issue_oidc("alice", Duration::minutes(1), now).unwrap();
        // 90s after a 60s token: within the 120s skew tolerance.
        let slightly_late = now + Duration::seconds(90);
        assert!(idp.validate(&SsoToken::Oidc(token), slightly_late).is_ok());
    }

    #[test]
    fn test_token_protocol_accessor() {
        let idp = provider();
        let now = Utc::now();
        let oidc = SsoToken::Oidc(idp.issue_oidc("alice", Duration::hours(1), now).unwrap());
        let saml = SsoToken::Saml(idp.issue_saml("alice", Duration::hours(1), now).unwrap());
        assert_eq!(oidc.protocol(), SsoProtocol::Oidc);
        assert_eq!(saml.protocol(), SsoProtocol::Saml2);
        assert_eq!(idp.issuer(), "https://idp.example");
    }
}
