//! Redaction of secrets in URLs and headers.
//!
//! Every error and log line this crate produces passes URLs through
//! [`redact_url`] and never prints the value of a header for which
//! [`is_sensitive_header`] is true. Use the same functions when logging
//! requests built with this crate.
//!
//! ```
//! use legalis_net::redact::{is_sensitive_header, redact_url, REDACTED};
//!
//! let shown = redact_url("https://user:pw@api.example/v1?access_token=abc&page=2");
//! assert_eq!(shown, "https://REDACTED:REDACTED@api.example/v1?access_token=REDACTED&page=2");
//! assert!(is_sensitive_header("Authorization"));
//! assert!(!is_sensitive_header("Content-Type"));
//! assert_eq!(REDACTED, "REDACTED");
//! ```

/// The placeholder that replaces secret values.
pub const REDACTED: &str = "REDACTED";

/// Header names whose values are always secret (compared case-insensitively).
const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "api-key",
    "x-amz-security-token",
    "x-goog-api-key",
    "idempotency-key",
];

/// Fragments that mark a header or query-parameter name as secret when they
/// occur anywhere in it (case-insensitively).
const SENSITIVE_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "signature",
    "credential",
    "session",
    "auth",
    "apikey",
    "api_key",
    "api-key",
    "private",
];

/// Query-parameter names that are secret although they contain none of the
/// fragments above.
const SENSITIVE_QUERY_NAMES: &[&str] = &["key", "sig", "code", "client_secret"];

/// Whether the value of the header `name` must never be logged.
///
/// True for `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie`,
/// API-key headers, and any header whose name contains `token`, `secret`,
/// `password`, `signature`, `credential`, `session`, `auth` or `api-key`.
pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_HEADERS.contains(&lower.as_str())
        || SENSITIVE_FRAGMENTS.iter().any(|f| lower.contains(f))
}

/// Whether the query parameter `name` carries a secret (access tokens, API
/// keys, AWS presigned-URL signatures and credentials, ...).
pub fn is_sensitive_query_parameter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_QUERY_NAMES.contains(&lower.as_str())
        || SENSITIVE_FRAGMENTS.iter().any(|f| lower.contains(f))
}

/// The header value as it may be logged: [`REDACTED`] for sensitive
/// headers, the value itself otherwise.
pub fn header_value_for_log<'a>(name: &str, value: &'a str) -> &'a str {
    if is_sensitive_header(name) {
        REDACTED
    } else {
        value
    }
}

/// A copy of `url` that is safe to log: user name and password are replaced
/// by [`REDACTED`], as are the values of sensitive query parameters (see
/// [`is_sensitive_query_parameter`]). The fragment is dropped.
///
/// The function works on the text, so it also redacts strings that are not
/// valid URLs.
pub fn redact_url(url: &str) -> String {
    // Drop the fragment: it never reaches the server and may hold tokens
    // (OAuth implicit flow).
    let url = url.split('#').next().unwrap_or("");
    let (before_query, query) = match url.split_once('?') {
        Some((head, query)) => (head, Some(query)),
        None => (url, None),
    };
    let mut out = redact_userinfo(before_query);
    if let Some(query) = query {
        out.push('?');
        let mut first = true;
        for pair in query.split('&') {
            if !first {
                out.push('&');
            }
            first = false;
            match pair.split_once('=') {
                Some((name, _value)) if is_sensitive_query_parameter(&percent_decode(name)) => {
                    out.push_str(name);
                    out.push('=');
                    out.push_str(REDACTED);
                }
                _ => out.push_str(pair),
            }
        }
    }
    out
}

fn redact_userinfo(head: &str) -> String {
    let Some(scheme_end) = head.find("://") else {
        return head.to_string();
    };
    let authority_start = scheme_end + 3;
    let rest = &head[authority_start..];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let Some(at) = authority.rfind('@') else {
        return head.to_string();
    };
    let userinfo = &authority[..at];
    let replacement = if userinfo.contains(':') {
        format!("{REDACTED}:{REDACTED}")
    } else {
        REDACTED.to_string()
    };
    format!(
        "{}{}{}",
        &head[..authority_start],
        replacement,
        &head[authority_start + at..]
    )
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push(high << 4 | low);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn userinfo_is_redacted() {
        assert_eq!(
            redact_url("https://alice:s3cret@host.example:8443/p"),
            "https://REDACTED:REDACTED@host.example:8443/p"
        );
        assert_eq!(
            redact_url("https://tokenonly@host.example/"),
            "https://REDACTED@host.example/"
        );
        // An `@` in the path is not userinfo.
        assert_eq!(
            redact_url("https://host.example/users/@me"),
            "https://host.example/users/@me"
        );
    }

    #[test]
    fn sensitive_query_values_are_redacted() {
        let url = "https://s3.example/obj?X-Amz-Credential=AKID%2F2015&X-Amz-Signature=abcd&X-Amz-Expires=60&api_key=k&key=z&q=hello";
        assert_eq!(
            redact_url(url),
            "https://s3.example/obj?X-Amz-Credential=REDACTED&X-Amz-Signature=REDACTED&X-Amz-Expires=60&api_key=REDACTED&key=REDACTED&q=hello"
        );
    }

    #[test]
    fn fragment_is_dropped_and_plain_urls_are_unchanged() {
        assert_eq!(
            redact_url("https://h.example/cb#access_token=x"),
            "https://h.example/cb"
        );
        assert_eq!(
            redact_url("http://127.0.0.1:8080/a/b?page=1"),
            "http://127.0.0.1:8080/a/b?page=1"
        );
        assert_eq!(redact_url("not a url"), "not a url");
    }

    #[test]
    fn percent_encoded_parameter_names_are_recognised() {
        assert_eq!(
            redact_url("https://h.example/?access%5Ftoken=x"),
            "https://h.example/?access%5Ftoken=REDACTED"
        );
    }

    #[test]
    fn header_classification() {
        for name in [
            "Authorization",
            "proxy-authorization",
            "Cookie",
            "SET-COOKIE",
            "X-Api-Key",
            "X-Auth-Token",
            "X-Amz-Security-Token",
            "Legalis-Signature",
            "Idempotency-Key",
        ] {
            assert!(is_sensitive_header(name), "{name}");
            assert_eq!(header_value_for_log(name, "v"), REDACTED);
        }
        for name in ["Content-Type", "Accept", "User-Agent", "X-Amz-Date", "Host"] {
            assert!(!is_sensitive_header(name), "{name}");
            assert_eq!(header_value_for_log(name, "v"), "v");
        }
    }
}
