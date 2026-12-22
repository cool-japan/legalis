//! Credentials for hosted IPFS services (Kubo behind a proxy, pinning
//! services, gateways with access tokens).

use base64::Engine;
use zeroize::Zeroizing;

use crate::error::NetError;

/// How requests authenticate. The secret is zeroized on drop and never
/// shown by `Debug`.
///
/// ```
/// use legalis_net::ipfs::IpfsAuth;
///
/// let auth = IpfsAuth::bearer("token-value")?;
/// assert!(!format!("{auth:?}").contains("token-value"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct IpfsAuth {
    name: String,
    value: Zeroizing<String>,
}

impl std::fmt::Debug for IpfsAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpfsAuth")
            .field("header", &self.name)
            .field("value", &"<redacted>")
            .finish()
    }
}

fn check_value(value: &str) -> Result<(), NetError> {
    if value.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) {
        return Err(NetError::InvalidRequest {
            reason: "credential contains control characters".to_string(),
        });
    }
    Ok(())
}

impl IpfsAuth {
    /// `Authorization: Bearer <token>`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for control characters.
    pub fn bearer(token: &str) -> Result<Self, NetError> {
        check_value(token)?;
        Ok(Self {
            name: "authorization".to_string(),
            value: Zeroizing::new(format!("Bearer {token}")),
        })
    }

    /// `Authorization: Basic base64(user:password)`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for a user name containing `:` or
    /// control characters.
    pub fn basic(user: &str, password: &str) -> Result<Self, NetError> {
        if user.contains(':') {
            return Err(NetError::InvalidRequest {
                reason: "basic-auth user name contains ':'".to_string(),
            });
        }
        check_value(user)?;
        check_value(password)?;
        let joined = Zeroizing::new(format!("{user}:{password}"));
        let encoded =
            Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(joined.as_bytes()));
        Ok(Self {
            name: "authorization".to_string(),
            value: Zeroizing::new(format!("Basic {}", encoded.as_str())),
        })
    }

    /// Any header carrying a secret (for example a service's API-key
    /// header).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an invalid header name or value.
    pub fn header(name: &str, value: &str) -> Result<Self, NetError> {
        let valid_name = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !valid_name {
            return Err(NetError::InvalidRequest {
                reason: "invalid header name".to_string(),
            });
        }
        check_value(value)?;
        Ok(Self {
            name: name.to_ascii_lowercase(),
            value: Zeroizing::new(value.to_string()),
        })
    }

    pub(crate) fn apply(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, NetError> {
        let mut value = reqwest::header::HeaderValue::from_str(&self.value).map_err(|_| {
            NetError::InvalidRequest {
                reason: "credential is not a valid header value".to_string(),
            }
        })?;
        value.set_sensitive(true);
        Ok(request.header(self.name.as_str(), value))
    }
}
