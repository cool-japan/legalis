//! HTTP methods and header collections.

use std::fmt;

use crate::error::NetError;
use crate::redact::header_value_for_log;

/// An HTTP request method.
///
/// ```
/// use legalis_net::http::Method;
///
/// assert!(Method::Get.is_idempotent());
/// assert!(!Method::Post.is_idempotent());
/// assert_eq!(Method::Patch.as_str(), "PATCH");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// `GET`
    Get,
    /// `HEAD`
    Head,
    /// `POST`
    Post,
    /// `PUT`
    Put,
    /// `PATCH`
    Patch,
    /// `DELETE`
    Delete,
    /// `OPTIONS`
    Options,
}

impl Method {
    /// The method token as sent on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Options => "OPTIONS",
        }
    }

    /// Whether the method is idempotent by definition (RFC 9110 §9.2.2):
    /// repeating the request has the same effect as sending it once.
    /// `POST` and `PATCH` are not.
    pub fn is_idempotent(self) -> bool {
        matches!(
            self,
            Self::Get | Self::Head | Self::Put | Self::Delete | Self::Options
        )
    }

    pub(crate) fn to_reqwest(self) -> reqwest::Method {
        match self {
            Self::Get => reqwest::Method::GET,
            Self::Head => reqwest::Method::HEAD,
            Self::Post => reqwest::Method::POST,
            Self::Put => reqwest::Method::PUT,
            Self::Patch => reqwest::Method::PATCH,
            Self::Delete => reqwest::Method::DELETE,
            Self::Options => reqwest::Method::OPTIONS,
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An ordered collection of HTTP headers.
///
/// Names are validated and stored in lower case; values are validated as
/// visible ASCII plus spaces and tabs. A name may occur more than once.
/// The [`fmt::Debug`] output redacts sensitive values (see
/// [`crate::redact::is_sensitive_header`]).
///
/// ```
/// use legalis_net::http::Headers;
///
/// let mut headers = Headers::new();
/// headers.insert("Content-Type", "application/json")?;
/// headers.insert("Authorization", "Bearer secret")?;
/// assert_eq!(headers.get("content-type"), Some("application/json"));
/// assert!(!format!("{headers:?}").contains("secret"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(String, String)>,
}

impl Headers {
    /// An empty collection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set `name` to `value`, replacing every earlier value of `name`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`] if the name is not an HTTP token or the
    /// value contains control characters.
    pub fn insert(&mut self, name: &str, value: &str) -> Result<(), NetError> {
        let name = validate_name(name)?;
        validate_value(&name, value)?;
        self.entries.retain(|(n, _)| *n != name);
        self.entries.push((name, value.to_string()));
        Ok(())
    }

    /// Add `value` for `name`, keeping earlier values.
    ///
    /// # Errors
    ///
    /// As [`Self::insert`].
    pub fn append(&mut self, name: &str, value: &str) -> Result<(), NetError> {
        let name = validate_name(name)?;
        validate_value(&name, value)?;
        self.entries.push((name, value.to_string()));
        Ok(())
    }

    /// Remove every value of `name`; returns whether any was present.
    pub fn remove(&mut self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        let before = self.entries.len();
        self.entries.retain(|(n, _)| *n != lower);
        before != self.entries.len()
    }

    /// The first value of `name` (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.entries
            .iter()
            .find(|(n, _)| *n == lower)
            .map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in insertion order.
    pub fn get_all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> + 'a {
        let lower = name.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(move |(n, _)| *n == lower)
            .map(|(_, v)| v.as_str())
    }

    /// Whether `name` is present.
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// All `(name, value)` pairs in insertion order; names are lower case.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Number of `(name, value)` pairs.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the collection is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn from_reqwest(map: &reqwest::header::HeaderMap) -> Self {
        let entries = map
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        Self { entries }
    }

    pub(crate) fn to_reqwest(&self) -> Result<reqwest::header::HeaderMap, NetError> {
        let mut map = reqwest::header::HeaderMap::with_capacity(self.entries.len());
        for (name, value) in &self.entries {
            let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| invalid(name, "not a valid header name"))?;
            let mut header_value = reqwest::header::HeaderValue::from_str(value)
                .map_err(|_| invalid(name, "not a valid header value"))?;
            if crate::redact::is_sensitive_header(name) {
                header_value.set_sensitive(true);
            }
            map.append(header_name, header_value);
        }
        Ok(map)
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.entries
                    .iter()
                    .map(|(n, v)| (n.as_str(), header_value_for_log(n, v))),
            )
            .finish()
    }
}

fn invalid(name: &str, reason: &str) -> NetError {
    NetError::InvalidHeader {
        name: name.to_string(),
        reason: reason.to_string(),
    }
}

fn validate_name(name: &str) -> Result<String, NetError> {
    let is_tchar = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
    if name.is_empty() || !name.chars().all(is_tchar) {
        return Err(invalid(name, "not an HTTP token"));
    }
    Ok(name.to_ascii_lowercase())
}

fn validate_value(name: &str, value: &str) -> Result<(), NetError> {
    let ok = value
        .bytes()
        .all(|b| b == b'\t' || (0x20..0x7f).contains(&b));
    if ok {
        Ok(())
    } else {
        Err(invalid(
            name,
            "the value contains control or non-ASCII characters",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_replaces_append_keeps() -> Result<(), NetError> {
        let mut h = Headers::new();
        h.insert("X-A", "1")?;
        h.append("x-a", "2")?;
        assert_eq!(h.get_all("X-A").collect::<Vec<_>>(), vec!["1", "2"]);
        h.insert("x-A", "3")?;
        assert_eq!(h.get_all("x-a").collect::<Vec<_>>(), vec!["3"]);
        assert!(h.remove("X-a"));
        assert!(h.is_empty());
        Ok(())
    }

    #[test]
    fn invalid_names_and_values_are_typed_errors() {
        let mut h = Headers::new();
        assert!(matches!(
            h.insert("bad name", "v"),
            Err(NetError::InvalidHeader { .. })
        ));
        assert!(matches!(
            h.insert("x", "line\r\nbreak"),
            Err(NetError::InvalidHeader { .. })
        ));
        // The value is never part of the error message.
        let err = h.insert("Authorization", "Bearer s3cret\n");
        assert!(err.is_err_and(|e| !e.to_string().contains("s3cret")));
    }

    #[test]
    fn debug_output_redacts_secrets() -> Result<(), NetError> {
        let mut h = Headers::new();
        h.insert("Cookie", "session=abc")?;
        h.insert("X-Request-Id", "r1")?;
        let shown = format!("{h:?}");
        assert!(!shown.contains("abc"), "{shown}");
        assert!(shown.contains("r1"), "{shown}");
        Ok(())
    }
}
