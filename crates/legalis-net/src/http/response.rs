//! Fully read HTTP responses.

use std::fmt;

use super::headers::Headers;
use crate::error::NetError;
use crate::redact::redact_url;

/// Longest body excerpt carried by [`NetError::Status`], in bytes.
pub const BODY_EXCERPT_LIMIT: usize = 512;

/// A response whose body has been read completely (within the size limit).
///
/// ```
/// use legalis_net::http::{Headers, Response};
///
/// let response = Response::new(200, Headers::new(), br#"{"ok":true}"#.to_vec(), "http://h.example/", 1);
/// #[derive(serde::Deserialize)]
/// struct Reply { ok: bool }
/// assert!(response.json::<Reply>()?.ok);
/// assert_eq!(response.attempts(), 1);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct Response {
    status: u16,
    headers: Headers,
    body: Vec<u8>,
    url: String,
    attempts: u32,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("url", &redact_url(&self.url))
            .field("headers", &self.headers)
            .field("body_len", &self.body.len())
            .field("attempts", &self.attempts)
            .finish()
    }
}

impl Response {
    /// Assemble a response (the client does this; public for tests and for
    /// code that adapts other transports).
    pub fn new(status: u16, headers: Headers, body: Vec<u8>, url: &str, attempts: u32) -> Self {
        Self {
            status,
            headers,
            body,
            url: url.to_string(),
            attempts,
        }
    }

    /// The HTTP status code.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Whether the status is in `200..=299`.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The response headers.
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The first value of header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }

    /// The final URL (after redirects), not redacted.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// How many attempts were made to obtain this response.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// The body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body bytes, by value.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// The body as UTF-8 text.
    ///
    /// # Errors
    ///
    /// [`NetError::Decode`] if the body is not valid UTF-8.
    pub fn text(&self) -> Result<String, NetError> {
        String::from_utf8(self.body.clone()).map_err(|e| NetError::Decode {
            what: "UTF-8 response body".to_string(),
            source: Box::new(e),
        })
    }

    /// The body parsed as JSON into `T`.
    ///
    /// # Errors
    ///
    /// [`NetError::Decode`] if the body is not valid JSON for `T`.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, NetError> {
        serde_json::from_slice(&self.body).map_err(|e| NetError::Decode {
            what: "JSON response body".to_string(),
            source: Box::new(e),
        })
    }

    /// Turn a non-2xx response into [`NetError::Status`] carrying the status
    /// and a bounded excerpt of the body.
    ///
    /// # Errors
    ///
    /// [`NetError::Status`] when the status is not in `200..=299`.
    pub fn error_for_status(self) -> Result<Self, NetError> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(self.status_error())
        }
    }

    pub(crate) fn status_error(&self) -> NetError {
        NetError::Status {
            status: self.status,
            url: redact_url(&self.url),
            body_excerpt: body_excerpt(&self.body),
        }
    }
}

/// At most [`BODY_EXCERPT_LIMIT`] bytes of `body`, lossily decoded, cut at a
/// character boundary, with control characters replaced by spaces.
pub(crate) fn body_excerpt(body: &[u8]) -> String {
    let cut = &body[..body.len().min(BODY_EXCERPT_LIMIT)];
    let text = String::from_utf8_lossy(cut);
    let mut excerpt: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    // A multi-byte character split at the limit decodes as U+FFFD; drop it.
    if body.len() > BODY_EXCERPT_LIMIT {
        if excerpt.ends_with('\u{FFFD}') {
            excerpt.pop();
        }
        excerpt.push_str("...");
    }
    excerpt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_is_bounded() {
        let body = vec![b'a'; 4096];
        let e = body_excerpt(&body);
        assert_eq!(e.len(), BODY_EXCERPT_LIMIT + 3);
        assert!(e.ends_with("..."));
        assert_eq!(body_excerpt(b"short\nbody"), "short body");
    }

    #[test]
    fn non_success_becomes_status_error() {
        let r = Response::new(
            404,
            Headers::new(),
            b"missing".to_vec(),
            "http://u:p@h.example/x?token=t",
            2,
        );
        match r.error_for_status() {
            Err(NetError::Status {
                status,
                url,
                body_excerpt,
            }) => {
                assert_eq!(status, 404);
                assert_eq!(body_excerpt, "missing");
                assert!(!url.contains("p@") && !url.contains("=t"), "{url}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn decode_errors_are_typed() {
        let r = Response::new(200, Headers::new(), vec![0xff], "http://h.example/", 1);
        assert!(matches!(r.text(), Err(NetError::Decode { .. })));
        assert!(matches!(
            r.json::<serde_json::Value>(),
            Err(NetError::Decode { .. })
        ));
    }
}
