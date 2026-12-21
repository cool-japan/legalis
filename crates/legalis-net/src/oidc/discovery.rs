//! OpenID Connect Discovery 1.0 provider metadata.

use serde_json::Value;

use super::error::OidcError;
use crate::error::NetError;

/// The provider metadata this client uses, from
/// `<issuer>/.well-known/openid-configuration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: Option<String>,
    end_session_endpoint: Option<String>,
    id_token_signing_alg_values_supported: Vec<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

fn discovery_error(reason: impl Into<String>) -> NetError {
    OidcError::Discovery {
        reason: reason.into(),
    }
    .into()
}

impl ProviderMetadata {
    /// Parse a discovery document for `expected_issuer`: its `issuer`
    /// must be byte-for-byte equal, and every endpoint must be an `https`
    /// URL (or `http` when `allow_http` is set, for development only).
    ///
    /// # Errors
    ///
    /// [`NetError::Oidc`]: [`OidcError::IssuerMismatch`] or
    /// [`OidcError::Discovery`].
    pub fn from_json(
        document: &[u8],
        expected_issuer: &str,
        allow_http: bool,
    ) -> Result<Self, NetError> {
        let value: Value = serde_json::from_slice(document)
            .map_err(|e| discovery_error(format!("not JSON: {e}")))?;
        let text = |name: &str| -> Result<Option<String>, NetError> {
            match value.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(discovery_error(format!("{name} is not a string"))),
            }
        };
        let list = |name: &str| -> Result<Option<Vec<String>>, NetError> {
            match value.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| discovery_error(format!("{name} has a non-string")))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(Some),
                Some(_) => Err(discovery_error(format!("{name} is not an array"))),
            }
        };
        let issuer = text("issuer")?.ok_or_else(|| discovery_error("issuer missing"))?;
        if issuer != expected_issuer {
            return Err(OidcError::IssuerMismatch {
                expected: expected_issuer.to_string(),
                actual: issuer,
            }
            .into());
        }
        let required = |name: &str| -> Result<String, NetError> {
            let url = text(name)?.ok_or_else(|| discovery_error(format!("{name} missing")))?;
            check_url(name, &url, allow_http)?;
            Ok(url)
        };
        let optional = |name: &str| -> Result<Option<String>, NetError> {
            let url = text(name)?;
            if let Some(url) = &url {
                check_url(name, url, allow_http)?;
            }
            Ok(url)
        };
        let metadata = Self {
            authorization_endpoint: required("authorization_endpoint")?,
            token_endpoint: required("token_endpoint")?,
            jwks_uri: required("jwks_uri")?,
            userinfo_endpoint: optional("userinfo_endpoint")?,
            end_session_endpoint: optional("end_session_endpoint")?,
            id_token_signing_alg_values_supported: list("id_token_signing_alg_values_supported")?
                .ok_or_else(|| {
                discovery_error("id_token_signing_alg_values_supported missing")
            })?,
            code_challenge_methods_supported: list("code_challenge_methods_supported")?,
            issuer,
        };
        if let Some(methods) = &metadata.code_challenge_methods_supported
            && !methods.iter().any(|m| m == "S256")
        {
            return Err(discovery_error("the provider does not support PKCE S256"));
        }
        Ok(metadata)
    }

    /// The issuer identifier.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The authorization endpoint.
    pub fn authorization_endpoint(&self) -> &str {
        &self.authorization_endpoint
    }

    /// The token endpoint.
    pub fn token_endpoint(&self) -> &str {
        &self.token_endpoint
    }

    /// The JWKS URI.
    pub fn jwks_uri(&self) -> &str {
        &self.jwks_uri
    }

    /// The UserInfo endpoint, if offered.
    pub fn userinfo_endpoint(&self) -> Option<&str> {
        self.userinfo_endpoint.as_deref()
    }

    /// The RP-initiated logout endpoint, if offered.
    pub fn end_session_endpoint(&self) -> Option<&str> {
        self.end_session_endpoint.as_deref()
    }

    /// The ID-token signature algorithms the provider may use.
    pub fn id_token_signing_alg_values_supported(&self) -> &[String] {
        &self.id_token_signing_alg_values_supported
    }
}

fn check_url(name: &str, url: &str, allow_http: bool) -> Result<(), NetError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| discovery_error(format!("{name} is not a URL: {e}")))?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if allow_http => Ok(()),
        other => Err(discovery_error(format!(
            "{name} uses the {other} scheme; https is required"
        ))),
    }
}

/// The discovery document URL of `issuer` (a trailing `/` is not
/// doubled).
pub(crate) fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    )
}
