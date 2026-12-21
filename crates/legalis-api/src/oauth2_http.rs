//! HTTP transport for the OAuth2 flows: the `oauth2` crate's
//! [`AsyncHttpClient`](oauth2::AsyncHttpClient) abstraction driven by a
//! [`legalis_net`] client.
//!
//! `oauth2` is built without its bundled reqwest 0.12 integration (which
//! would link the `ring` crypto backend), so requests are translated here:
//! [`execute`] turns an [`oauth2::HttpRequest`] into a reqwest 0.13 request
//! on a client that carries the Pure Rust rustls provider, and the answer
//! back into an [`oauth2::HttpResponse`].
//!
//! OAuth2 endpoints must not be followed through redirects (RFC 6749
//! §5.1/§5.2 responses are delivered directly; following a redirect could
//! leak the authorization code, client credentials or a bearer token to
//! another origin). The client is therefore built with redirects disabled
//! and every 3xx answer is reported as [`OAuth2HttpError::Redirect`].

use std::error::Error as StdError;

use oauth2::{HttpRequest, HttpResponse};

/// Largest response body accepted from an OAuth2 endpoint (1 MiB). Token
/// and user-info documents are a few kilobytes; anything larger is refused
/// instead of being buffered.
pub(crate) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Failure of one HTTP exchange with an OAuth2 endpoint.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OAuth2HttpError {
    /// Connecting, sending or receiving failed.
    #[error("HTTP request failed")]
    Request(#[source] reqwest::Error),
    /// The endpoint answered with a redirect, which is never followed.
    #[error(
        "endpoint answered with a {status} redirect to {location}; redirects are not followed for OAuth2 requests"
    )]
    Redirect { status: u16, location: String },
    /// The response body exceeded [`MAX_RESPONSE_BYTES`].
    #[error("response body exceeds {limit} bytes")]
    TooLarge { limit: usize },
    /// The response could not be represented as an `http::Response`.
    #[error("invalid HTTP response: {0}")]
    InvalidResponse(#[source] oauth2::http::Error),
}

/// Build the HTTP client used for OAuth2 requests from `options`, with
/// redirects disabled regardless of what `options` says.
pub(crate) fn build_client(
    options: legalis_net::HttpClientOptions,
) -> Result<reqwest::Client, legalis_net::NetError> {
    options.max_redirects(0).build()
}

/// Perform one OAuth2 request on `client`.
///
/// # Errors
///
/// See [`OAuth2HttpError`]. Non-2xx statuses other than redirects are
/// returned as responses: `oauth2` parses their RFC 6749 error bodies.
pub(crate) async fn execute(
    client: &reqwest::Client,
    request: HttpRequest,
) -> Result<HttpResponse, OAuth2HttpError> {
    let (parts, body) = request.into_parts();
    let response = client
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers)
        .body(body)
        .send()
        .await
        .map_err(OAuth2HttpError::Request)?;

    let status = response.status();
    reject_redirect(&response)?;
    let headers = response.headers().clone();
    let body = read_limited(response, MAX_RESPONSE_BYTES).await?;

    let mut builder = oauth2::http::Response::builder().status(status);
    if let Some(target) = builder.headers_mut() {
        *target = headers;
    }
    builder.body(body).map_err(OAuth2HttpError::InvalidResponse)
}

/// Report a 3xx response as [`OAuth2HttpError::Redirect`].
pub(crate) fn reject_redirect(response: &reqwest::Response) -> Result<(), OAuth2HttpError> {
    let status = response.status();
    if !status.is_redirection() {
        return Ok(());
    }
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("<no Location header>")
        .to_string();
    Err(OAuth2HttpError::Redirect {
        status: status.as_u16(),
        location,
    })
}

/// Read the whole body, failing once it grows beyond `limit` bytes.
pub(crate) async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, OAuth2HttpError> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(OAuth2HttpError::TooLarge { limit });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(OAuth2HttpError::Request)? {
        if body.len() + chunk.len() > limit {
            return Err(OAuth2HttpError::TooLarge { limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Render an error with its whole `source()` chain, `outer: inner: ...`.
/// `oauth2`'s error types keep the transport error only as a source, so
/// their `Display` alone would hide why a request failed.
pub(crate) fn error_chain(error: &(dyn StdError + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] Inner);

    #[derive(Debug, thiserror::Error)]
    #[error("inner detail")]
    struct Inner;

    #[test]
    fn error_chain_includes_sources() {
        assert_eq!(error_chain(&Outer(Inner)), "outer: inner detail");
    }

    #[test]
    fn redirect_error_names_status_and_target() {
        let err = OAuth2HttpError::Redirect {
            status: 302,
            location: "https://elsewhere.example/".to_string(),
        };
        let text = err.to_string();
        assert!(text.contains("302"), "{text}");
        assert!(text.contains("https://elsewhere.example/"), "{text}");
        assert!(text.contains("redirect"), "{text}");
    }

    #[test]
    fn client_builds_without_process_provider() {
        let options = legalis_net::HttpClientOptions::new().no_proxy();
        assert!(build_client(options).is_ok());
    }
}
