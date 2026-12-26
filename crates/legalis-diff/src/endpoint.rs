//! Addresses of the services this crate sends statutes and credentials to.

use crate::service_error::{ServiceError, ServiceResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{HttpClient, Request, RetryPolicy};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

/// Scheme, host and port of a normalized URL.
pub(crate) fn origin(url: &str) -> &str {
    let host = url.find("://").map_or(0, |at| at + 3);
    let end = url[host..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |at| host + at);
    &url[..end]
}

pub(crate) fn is_loopback(url: &str) -> bool {
    let host = origin(url).rsplit("://").next().unwrap_or_default();
    is_loopback_host(match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    })
}

/// Whether a host name or address, without a port, is this machine.
pub(crate) fn is_loopback_host(name: &str) -> bool {
    name == "localhost"
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// The normalized form of an address that an operator configured. Statutes and
/// credentials go there, so it is `https`, or `http` on the loopback
/// interface, and has no credentials of its own.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] for any other address.
pub(crate) fn checked(what: &str, url: &str) -> ServiceResult<String> {
    let url = Request::get(url)?.url().to_string();
    if origin(&url).contains('@') {
        return Err(ServiceError::invalid(format!(
            "the address of {what} has credentials in it"
        )));
    }
    if !url.starts_with("https://") && !is_loopback(&url) {
        return Err(ServiceError::invalid(format!(
            "the address of {what} is not an https address"
        )));
    }
    Ok(url)
}

/// As [`checked`], for the beginning of addresses: without a query, a fragment
/// and a slash at its end.
pub(crate) fn checked_base(what: &str, url: &str) -> ServiceResult<String> {
    let url = checked(what, url)?;
    if url.contains(['?', '#']) {
        return Err(ServiceError::invalid(format!(
            "the address of {what} has a query or a fragment"
        )));
    }
    Ok(url.trim_end_matches('/').to_string())
}

/// How the HTTP clients of a service are made. Redirects are never followed:
/// they would take credentials and statutes elsewhere.
///
/// The client itself is not kept, because its pooled connections belong to the
/// runtime that opened them.
#[derive(Clone, Default)]
pub(crate) struct HttpSetup {
    /// Shared, because `AssertUnwindSafe` cannot be cloned; only read.
    options: Arc<AssertUnwindSafe<HttpClientOptions>>,
    retry: RetryPolicy,
}

impl HttpSetup {
    pub(crate) fn set_options(&mut self, options: HttpClientOptions) {
        self.options = Arc::new(AssertUnwindSafe(options));
    }

    pub(crate) fn set_retry(&mut self, retry: RetryPolicy) {
        self.retry = retry;
    }

    pub(crate) fn client(&self) -> ServiceResult<HttpClient> {
        Ok(HttpClient::builder(self.options.0.clone().max_redirects(0))
            .retry_policy(self.retry.clone())
            .build()?)
    }
}

/// A text of a peer, shortened and with control characters escaped.
pub(crate) fn excerpt(text: &str) -> String {
    let short: String = text.chars().take(300).collect();
    format!("{short:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statutes_leave_the_machine_encrypted_only() {
        for good in [
            "https://api.example",
            "http://127.0.0.1:8080/x",
            "http://[::1]:80/",
            "http://localhost/",
        ] {
            assert!(checked("it", good).is_ok(), "{good}");
        }
        for bad in [
            "http://api.example/",
            "https://user:pw@api.example/",
            "http://localhost:x@evil.example/",
            "http://localhost:80@evil.example/",
            "http://localhost.evil.example/",
            "http://127.0.0.1.evil.example/",
            "ftp://127.0.0.1/",
            "api.example",
            "",
        ] {
            assert!(checked("it", bad).is_err(), "{bad}");
        }
        assert_eq!(
            checked_base("it", "https://api.example/v4/")
                .ok()
                .as_deref(),
            Some("https://api.example/v4")
        );
        assert!(checked_base("it", "https://api.example/?a=b").is_err());
    }
}
