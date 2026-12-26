//! Which hosts are asked when an address comes from data.

use crate::{LodError, LodResult};
use oxixml_iri::{Iri, IriRef};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub(crate) enum Hosts {
    /// In lower case, with the port unless it is the usual one.
    Listed(BTreeSet<String>),
    AnyWithName,
}

impl Hosts {
    pub(crate) fn listed<'a>(hosts: impl IntoIterator<Item = &'a str>) -> Self {
        Self::Listed(hosts.into_iter().map(str::to_ascii_lowercase).collect())
    }

    /// The host of a URL, written as [`legalis_net::http::Request::url`]
    /// does, or why it is not asked.
    pub(crate) fn allowed<'a>(&self, url: &'a str) -> Result<&'a str, String> {
        let rest = url.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if host.is_empty() || host.contains('@') {
            return Err("a URL with a user name or without a host".to_string());
        }
        let allowed = match self {
            Self::Listed(hosts) => hosts.contains(host),
            Self::AnyWithName => is_public_name(host),
        };
        if allowed {
            Ok(host)
        } else {
            Err(format!("the host {host} is not allowed"))
        }
    }
}

/// Whether a host, as a URL parser writes it, is a name that is not the
/// machine itself. Every spelling of an IPv4 address has been turned into
/// four numbers by then.
pub(crate) fn is_public_name(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    let name = name.trim_end_matches('.');
    let last = name.rsplit('.').next().unwrap_or_default();
    !name.is_empty()
        && !host.starts_with('[')
        && last != "localhost"
        && !last.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Resolves a reference against the address of the document it is in.
pub(crate) fn resolve(base: &str, reference: &str) -> LodResult<String> {
    let invalid = |e: String| LodError::InvalidUri(format!("{reference:?}: {e}"));
    let base = Iri::parse(base).map_err(|e| invalid(e.to_string()))?;
    let reference = IriRef::parse(reference).map_err(|e| invalid(e.to_string()))?;
    Ok(base
        .resolve(&reference)
        .map_err(|e| invalid(e.to_string()))?
        .as_str()
        .to_string())
}
