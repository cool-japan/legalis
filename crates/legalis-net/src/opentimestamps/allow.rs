//! Which calendars may be contacted when upgrading a proof.

use std::fmt;

use crate::error::NetError;

/// The calendar patterns the reference client trusts by default: every
/// host under `calendar.opentimestamps.org`, `calendar.eternitywall.com`
/// and `calendar.catallaxy.com`, over HTTPS on the default port.
pub const DEFAULT_ALLOWED_CALENDARS: [&str; 3] = [
    "https://*.calendar.opentimestamps.org",
    "https://*.calendar.eternitywall.com",
    "https://*.calendar.catallaxy.com",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parts {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
}

fn split(url: &str) -> Option<Parts> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    if !rest.is_ascii() || rest.contains(['?', '#', '@', '[', ']', '%', '\\', ' ']) {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port.parse::<u16>().ok()?)),
        None => (authority, None),
    };
    if host.is_empty() {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let path = path.trim_end_matches('/').to_string();
    Some(Parts {
        scheme,
        host: host.to_ascii_lowercase(),
        port: port.filter(|p| *p != default_port),
        path,
    })
}

/// Glob match where `*` stands for any run of host characters. Both
/// arguments are ASCII (checked by `split`).
fn host_matches(pattern: &[u8], host: &[u8]) -> bool {
    match pattern.iter().position(|b| *b == b'*') {
        None => pattern == host,
        Some(star) => {
            let (prefix, suffix) = (&pattern[..star], &pattern[star + 1..]);
            host.starts_with(prefix)
                && (prefix.len()..=host.len()).any(|start| host_matches(suffix, &host[start..]))
        }
    }
}

/// An allow list of calendar URLs.
///
/// A proof's pending attestations name the calendar to ask for the
/// complete proof. Those names come from the proof, so they are untrusted:
/// [`super::CalendarClient::upgrade`] contacts a calendar only if its URI
/// matches an entry here. An entry is `scheme://host[:port][/path]`, where
/// the host may contain `*` (any run of host characters, dots included),
/// as in the reference client. Scheme, port and path must match exactly.
///
/// ```
/// use legalis_net::opentimestamps::CalendarAllowList;
///
/// let list = CalendarAllowList::default();
/// assert!(list.allows("https://alice.btc.calendar.opentimestamps.org"));
/// assert!(!list.allows("http://alice.btc.calendar.opentimestamps.org"));
/// assert!(!list.allows("https://calendar.example"));
/// let list = CalendarAllowList::empty().allow("http://127.0.0.1:8080")?;
/// assert!(list.allows("http://127.0.0.1:8080/"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct CalendarAllowList {
    patterns: Vec<Pattern>,
}

impl fmt::Debug for CalendarAllowList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.patterns.iter().map(|p| {
                format!(
                    "{}://{}{}{}",
                    p.scheme,
                    p.host,
                    p.port.map(|p| format!(":{p}")).unwrap_or_default(),
                    p.path
                )
            }))
            .finish()
    }
}

impl Default for CalendarAllowList {
    /// [`DEFAULT_ALLOWED_CALENDARS`].
    fn default() -> Self {
        let mut list = Self::empty();
        for entry in DEFAULT_ALLOWED_CALENDARS {
            if let Some(parts) = split(entry) {
                list.patterns.push(Pattern {
                    scheme: parts.scheme,
                    host: parts.host,
                    port: parts.port,
                    path: parts.path,
                });
            }
        }
        list
    }
}

impl CalendarAllowList {
    /// An empty list (no calendar may be contacted).
    pub fn empty() -> Self {
        Self {
            patterns: Vec::new(),
        }
    }

    /// Add an entry.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] for an entry that is not
    /// `http(s)://host[:port][/path]` (queries, fragments, user
    /// information and percent-encoding are refused).
    pub fn allow(mut self, entry: &str) -> Result<Self, NetError> {
        let parts = split(entry).ok_or_else(|| NetError::InvalidUrl {
            url: crate::redact::redact_url(entry),
            reason: "a calendar allow-list entry is http(s)://host[:port][/path]".to_string(),
        })?;
        let pattern = Pattern {
            scheme: parts.scheme,
            host: parts.host,
            port: parts.port,
            path: parts.path,
        };
        if !self.patterns.contains(&pattern) {
            self.patterns.push(pattern);
        }
        Ok(self)
    }

    /// Whether `uri` matches an entry.
    pub fn allows(&self, uri: &str) -> bool {
        let Some(parts) = split(uri) else {
            return false;
        };
        if parts.host.contains('*') {
            return false;
        }
        self.patterns.iter().any(|p| {
            p.scheme == parts.scheme
                && p.port == parts.port
                && p.path == parts.path
                && host_matches(p.host.as_bytes(), parts.host.as_bytes())
        })
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(host_matches(b"*.example.org", b"a.example.org"));
        assert!(host_matches(b"*.example.org", b"a.b.example.org"));
        assert!(!host_matches(b"*.example.org", b"example.org"));
        assert!(!host_matches(b"*.example.org", b"a.example.org.evil"));
        assert!(host_matches(b"a*c", b"abc"));
        assert!(host_matches(b"a*c", b"ac"));
        assert!(!host_matches(b"a*c", b"acb"));
        assert!(host_matches(b"*a*", b"xxaxx"));
    }

    #[test]
    fn untrusted_shapes_are_refused() {
        let list = CalendarAllowList::default();
        for uri in [
            "https://alice.btc.calendar.opentimestamps.org:444",
            "https://alice.btc.calendar.opentimestamps.org/x",
            "https://user@alice.btc.calendar.opentimestamps.org",
            "https://alice.btc.calendar.opentimestamps.org?q",
            "ftp://alice.btc.calendar.opentimestamps.org",
            "https://*.calendar.opentimestamps.org",
            "alice.btc.calendar.opentimestamps.org",
        ] {
            assert!(!list.allows(uri), "{uri}");
        }
        assert!(list.allows("https://alice.btc.calendar.opentimestamps.org:443/"));
    }
}
