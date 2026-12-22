//! The HTTP-Redirect binding (DEFLATE, base64, URL encoding, detached
//! query-string signature) and the HTTP-POST binding (base64 in an HTML
//! form), SAML Bindings 2.0 sections 3.4 and 3.5.

#[cfg(any(test, feature = "test-util"))]
use std::io::Read as _;

#[cfg(any(test, feature = "test-util"))]
use crate::oidc::form::decode_component;
use crate::oidc::form::encode_component;
#[cfg(any(test, feature = "test-util"))]
use crate::saml::codec::decode_base64;
use crate::saml::codec::{encode_base64, escape_attribute};
use crate::saml::error::SamlError;

/// Largest `RelayState` (SAML Bindings 3.4.3 and 3.5.3: 80 bytes).
pub const MAX_RELAY_STATE_BYTES: usize = 80;

/// Check an outgoing or incoming `RelayState`.
pub(crate) fn check_relay_state(relay_state: &str) -> Result<(), SamlError> {
    if relay_state.len() > MAX_RELAY_STATE_BYTES {
        return Err(SamlError::binding(format!(
            "RelayState longer than {MAX_RELAY_STATE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// `base64(DEFLATE(xml))` for the redirect binding.
pub(crate) fn deflate_encode(xml: &str) -> Result<String, SamlError> {
    let compressed = oxiarc_deflate::deflate(xml.as_bytes(), 6)
        .map_err(|e| SamlError::binding(format!("DEFLATE failed: {e}")))?;
    Ok(encode_base64(&compressed))
}

/// Inverse of [`deflate_encode`], with the inflated size bounded by
/// `max_bytes` (the identity-provider side: used by the mock identity
/// provider).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn deflate_decode(value: &str, max_bytes: usize) -> Result<String, SamlError> {
    let compressed = decode_base64(value, "SAML message", max_bytes.saturating_mul(2))?;
    let mut reader = oxiarc_deflate::InflateReader::raw(compressed.as_slice()).take(
        u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    let mut out = Vec::new();
    reader
        .read_to_end(&mut out)
        .map_err(|_| SamlError::binding("invalid DEFLATE data"))?;
    if out.len() > max_bytes {
        return Err(SamlError::limit("inflated SAML message bytes", max_bytes));
    }
    String::from_utf8(out).map_err(|_| SamlError::binding("the SAML message is not UTF-8"))
}

/// The query string of a redirect-binding message without its signature,
/// which is also the octet string the signature covers:
/// `SAMLRequest=...&RelayState=...&SigAlg=...`.
pub(crate) fn redirect_query(
    parameter: &str,
    encoded_message: &str,
    relay_state: Option<&str>,
    sig_alg: Option<&str>,
) -> String {
    let mut query = format!("{parameter}={}", encode_component(encoded_message));
    if let Some(relay_state) = relay_state {
        query.push_str("&RelayState=");
        query.push_str(&encode_component(relay_state));
    }
    if let Some(sig_alg) = sig_alg {
        query.push_str("&SigAlg=");
        query.push_str(&encode_component(sig_alg));
    }
    query
}

/// Append a query string to an endpoint URL.
pub(crate) fn append_query(location: &str, query: &str) -> String {
    let separator = if location.contains('?') { '&' } else { '?' };
    format!("{location}{separator}{query}")
}

/// A message received by the redirect binding.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RedirectMessage {
    /// `SAMLRequest` or `SAMLResponse`.
    pub(crate) parameter: String,
    pub(crate) xml: String,
    pub(crate) relay_state: Option<String>,
    pub(crate) sig_alg: Option<String>,
    pub(crate) signature: Option<Vec<u8>>,
    /// The octets the signature covers, rebuilt from the parameters as
    /// they were encoded in the URL.
    pub(crate) signed_octets: String,
}

/// Parse a redirect-binding URL (or its query string).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn decode_redirect(url: &str, max_bytes: usize) -> Result<RedirectMessage, SamlError> {
    if url.len() > max_bytes.saturating_mul(3) {
        return Err(SamlError::limit(
            "redirect URL bytes",
            max_bytes.saturating_mul(3),
        ));
    }
    let query = match url.split_once('?') {
        Some((_, query)) => query,
        None => url,
    };
    let query = query.split('#').next().unwrap_or_default();
    let mut message: Option<(&str, &str)> = None;
    let mut relay_state: Option<&str> = None;
    let mut sig_alg: Option<&str> = None;
    let mut signature: Option<&str> = None;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let slot = match name {
            "SAMLRequest" | "SAMLResponse" => {
                if message.is_some() {
                    return Err(SamlError::binding("two SAML messages in one URL"));
                }
                message = Some((name, value));
                continue;
            }
            "RelayState" => &mut relay_state,
            "SigAlg" => &mut sig_alg,
            "Signature" => &mut signature,
            _ => continue,
        };
        if slot.is_some() {
            return Err(SamlError::binding(format!("{name} given twice")));
        }
        *slot = Some(value);
    }
    let (parameter, raw_message) = message.ok_or_else(|| SamlError::binding("no SAML message"))?;
    let mut signed_octets = format!("{parameter}={raw_message}");
    if let Some(raw) = relay_state {
        signed_octets.push_str("&RelayState=");
        signed_octets.push_str(raw);
    }
    if let Some(raw) = sig_alg {
        signed_octets.push_str("&SigAlg=");
        signed_octets.push_str(raw);
    }
    let relay_state = relay_state.map(decode_component);
    if let Some(relay_state) = &relay_state {
        check_relay_state(relay_state)?;
    }
    let signature = signature
        .map(|raw| decode_base64(&decode_component(raw), "Signature", 16 * 1024))
        .transpose()?;
    Ok(RedirectMessage {
        parameter: parameter.to_string(),
        xml: deflate_decode(&decode_component(raw_message), max_bytes)?,
        relay_state,
        sig_alg: sig_alg.map(decode_component),
        signature,
        signed_octets,
    })
}

/// A message to deliver by the HTTP-POST binding: the browser posts
/// `parameter=value` (and `RelayState`) to `action`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostForm {
    pub(crate) action: String,
    pub(crate) parameter: &'static str,
    pub(crate) value: String,
    pub(crate) relay_state: Option<String>,
}

impl PostForm {
    /// Where the form is posted.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// The form field name (`SAMLRequest`).
    pub fn parameter(&self) -> &str {
        self.parameter
    }

    /// The base64 message.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The `RelayState`, if any.
    pub fn relay_state(&self) -> Option<&str> {
        self.relay_state.as_deref()
    }

    /// An HTML page that posts the form when loaded (with a button for
    /// browsers without scripts). Every value is escaped.
    pub fn html(&self) -> String {
        let relay = self
            .relay_state
            .as_ref()
            .map(|relay| {
                format!(
                    "<input type=\"hidden\" name=\"RelayState\" value=\"{}\"/>",
                    escape_attribute(relay)
                )
            })
            .unwrap_or_default();
        format!(
            "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>SAML</title></head>\
             <body onload=\"document.forms[0].submit()\">\
             <form method=\"post\" action=\"{}\">\
             <input type=\"hidden\" name=\"{}\" value=\"{}\"/>{relay}\
             <noscript><button type=\"submit\">Continue</button></noscript>\
             </form></body></html>",
            escape_attribute(&self.action),
            self.parameter,
            escape_attribute(&self.value)
        )
    }
}
