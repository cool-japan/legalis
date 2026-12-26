//! Asking servers whether links are dead (feature `link-check`).
//!
//! ```no_run
//! use legalis_lod::link_check::LinkChecker;
//! use legalis_lod::linked_data::LinkValidator;
//! use legalis_net::http::{HttpClient, HttpClientOptions};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let http = HttpClient::new(&HttpClientOptions::new())?;
//! let checker = LinkChecker::new(&http, ["www.w3.org", "www.legislation.gov.uk"])?;
//! let mut validator = LinkValidator::new();
//! validator.add_uri("http://www.w3.org/ns/prov#Entity");
//! for (link, status) in validator.validate_with(&checker).await {
//!     println!("{link}: {status:?}");
//! }
//! println!("dead: {:?}", validator.get_broken_links());
//! # Ok(())
//! # }
//! ```

use crate::linked_data::{ValidationResult, malformed_link};
use crate::remote_hosts::{Hosts, resolve, without_fragment};
use crate::{LodError, LodResult};
use legalis_net::NetError;
use legalis_net::http::{HttpClient, Method, Request, Response};

/// Most bytes of an answer.
const MAX_RESPONSE_BYTES: u64 = 4 << 20;
/// Most redirects that are followed for a link.
const MAX_REDIRECTS: usize = 10;

const ACCEPT: &str = "text/turtle, application/ld+json;q=0.9, application/rdf+xml;q=0.9, \
                      text/html;q=0.8, */*;q=0.5";

/// What is known about a link.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkStatus {
    /// The server has the document.
    Found {
        /// Where, after all redirects.
        address: String,
    },
    /// The server says that it does not have the document.
    NotFound {
        /// 404 or 410.
        status: u16,
    },
    /// The server answered with neither: it is busy or broken, or does not
    /// say who may read the document.
    Undecided {
        /// The status of the answer.
        status: u16,
    },
    /// There was no answer in time.
    TimedOut,
    /// There was no answer that could be read. The server may be gone, or
    /// this machine may be offline.
    Failed(String),
    /// No server was asked, for this reason.
    NotAsked(String),
    /// The link is no absolute IRI, or one of HTTP without a host.
    Malformed(String),
}

impl LinkStatus {
    /// The status in the terms of
    /// [`LinkValidator`](crate::linked_data::LinkValidator).
    /// [`ValidationResult::Broken`] is only for what is certain; everything
    /// that could be otherwise tomorrow is [`ValidationResult::Skipped`].
    #[must_use]
    pub fn result(&self) -> ValidationResult {
        match self {
            Self::Found { .. } => ValidationResult::Valid,
            Self::NotFound { .. } | Self::Malformed(_) => ValidationResult::Broken,
            Self::TimedOut => ValidationResult::Timeout,
            Self::Undecided { .. } | Self::Failed(_) | Self::NotAsked(_) => {
                ValidationResult::Skipped
            }
        }
    }
}

/// Asks servers for the documents that links name.
///
/// Links usually come from somebody else's data, and checking one sends a
/// request to the host it names. So the checker asks only the hosts you list,
/// for redirects as well. An answer over HTTP without TLS is taken for what
/// it says, though anybody on the way can change it.
#[derive(Debug, Clone)]
pub struct LinkChecker {
    http: HttpClient,
    hosts: Hosts,
}

impl LinkChecker {
    fn with(http: &HttpClient, hosts: Hosts) -> LodResult<Self> {
        let http = http
            .without_redirects()
            .map_err(|e| LodError::SerializationError(e.to_string()))?;
        Ok(Self { http, hosts })
    }

    /// A checker that asks only these hosts, each written as in a URL
    /// (`example.org` or `example.org:8443`).
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the HTTP client cannot be made.
    pub fn new<'a>(http: &HttpClient, hosts: impl IntoIterator<Item = &'a str>) -> LodResult<Self> {
        Self::with(http, Hosts::listed(hosts))
    }

    /// A checker that asks whichever host a link names, except IP addresses
    /// and `localhost`. Use it only where a request to any host with a name,
    /// those of your own network included, does no harm.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn for_any_host(http: &HttpClient) -> LodResult<Self> {
        Self::with(http, Hosts::AnyWithName)
    }

    /// Asks for the document of a link with `HEAD`, and with `GET` when the
    /// answer to that is no success. Up to ten redirects are followed.
    /// Whether the document has something with the fragment of the link is
    /// not looked at.
    pub async fn check(&self, link: &str) -> LinkStatus {
        if let Some(reason) = malformed_link(link) {
            return LinkStatus::Malformed(reason);
        }
        let mut address = without_fragment(link).to_string();
        for _ in 0..=MAX_REDIRECTS {
            let response = match self.ask(&address).await {
                Ok(response) => response,
                Err(status) => return status,
            };
            match (response.status(), response.header("location")) {
                (200..=299, _) => return LinkStatus::Found { address },
                (status @ (404 | 410), _) => return LinkStatus::NotFound { status },
                (301 | 302 | 303 | 307 | 308, Some(location)) => {
                    match resolve(&address, location) {
                        Ok(next) => address = without_fragment(&next).to_string(),
                        Err(e) => return LinkStatus::Failed(format!("redirected to {e}")),
                    }
                }
                (status, _) => return LinkStatus::Undecided { status },
            }
        }
        LinkStatus::Failed(format!("more than {MAX_REDIRECTS} redirects"))
    }

    async fn ask(&self, address: &str) -> Result<Response, LinkStatus> {
        let head = self.send(Method::Head, address).await?;
        match head.status() {
            // A server that is busy is not asked twice.
            200..=399 | 429 | 503 => Ok(head),
            _ => self.send(Method::Get, address).await,
        }
    }

    async fn send(&self, method: Method, address: &str) -> Result<Response, LinkStatus> {
        let failed = |error: NetError| {
            if error.is_timeout() {
                LinkStatus::TimedOut
            } else {
                LinkStatus::Failed(error.to_string())
            }
        };
        let request = Request::new(method, address)
            .and_then(|request| request.header("accept", ACCEPT))
            .map_err(|e| LinkStatus::NotAsked(e.to_string()))?
            .max_response_bytes(MAX_RESPONSE_BYTES);
        self.hosts
            .allowed(request.url())
            .map_err(LinkStatus::NotAsked)?;
        self.http.send_any_status(request).await.map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linked_data::LinkValidator;
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse};
    use std::sync::Arc;
    use std::time::Duration;

    fn checker(server: &MockHttpServer) -> LinkChecker {
        let http = HttpClient::builder(server.client_options())
            .retry_policy(RetryPolicy::new().max_attempts(2))
            .clock(Arc::new(ManualClock::new()))
            .build()
            .unwrap();
        LinkChecker::new(&http, [server.addr().to_string().as_str()]).unwrap()
    }

    fn asked(server: &MockHttpServer) -> Vec<String> {
        let requests = server.requests();
        requests
            .iter()
            .map(|r| format!("{} {}", r.method(), r.path()))
            .collect()
    }

    #[tokio::test]
    async fn the_status_of_the_server_decides() {
        let server = MockHttpServer::start().unwrap();
        let checker = checker(&server);
        for (status, expected) in [
            (200, ValidationResult::Valid),
            (204, ValidationResult::Valid),
            (404, ValidationResult::Broken),
            (410, ValidationResult::Broken),
            (300, ValidationResult::Skipped),
            (302, ValidationResult::Skipped),
            (401, ValidationResult::Skipped),
            (403, ValidationResult::Skipped),
            (429, ValidationResult::Skipped),
            (500, ValidationResult::Skipped),
            (503, ValidationResult::Skipped),
        ] {
            let path = format!("/{status}");
            server.on("*", &path).respond(MockResponse::new(status));
            let found = checker.check(&server.url(&path)).await;
            assert_eq!(found.result(), expected, "{status}: {found:?}");
        }
    }

    #[tokio::test]
    async fn a_refused_head_is_asked_again_with_get() {
        let server = MockHttpServer::start().unwrap();
        let checker = checker(&server);
        for (path, head, get, expected) in [
            ("/a", 405, 200, ValidationResult::Valid),
            ("/b", 404, 200, ValidationResult::Valid),
            ("/c", 501, 404, ValidationResult::Broken),
        ] {
            server.on("HEAD", path).respond(MockResponse::new(head));
            server.on("GET", path).respond(MockResponse::new(get));
            let found = checker.check(&server.url(path)).await;
            assert_eq!(found.result(), expected, "{path}: {found:?}");
        }
        // The size of a document does not matter to HEAD; an answer to GET
        // that is too long to be read says nothing.
        let long = MockResponse::ok().body(vec![b' '; (MAX_RESPONSE_BYTES + 1) as usize]);
        server.on("*", "/long").respond(long.clone());
        let found = checker.check(&server.url("/long")).await;
        assert_eq!(found.result(), ValidationResult::Valid);
        server.on("HEAD", "/get").respond(MockResponse::new(405));
        server.on("GET", "/get").respond(long);
        let found = checker.check(&server.url("/get")).await;
        assert!(matches!(found, LinkStatus::Failed(_)), "{found:?}");
    }

    #[tokio::test]
    async fn redirects_are_followed_to_listed_hosts() {
        let server = MockHttpServer::start().unwrap();
        let other = MockHttpServer::start().unwrap();
        let to = |status, place: &str| MockResponse::new(status).header("location", place);
        server.on("*", "/id").respond(to(303, "/doc/id#it"));
        server.on("*", "/doc/id").respond(to(301, "../page"));
        server.on("*", "/page").respond(MockResponse::ok());
        server.on("*", "/gone").respond(to(302, "/nowhere"));
        server.on("*", "/loop").respond(to(302, "/loop"));
        server.on("*", "/out").respond(to(302, &other.url("/x")));
        server
            .on("*", "/file")
            .respond(to(302, "file:///etc/hosts"));
        server.on("*", "/bad").respond(to(302, "http://a b/"));
        let checker = checker(&server);
        let check = async |path: &str| checker.check(&server.url(path)).await;
        let address = server.url("/page");
        assert_eq!(check("/id").await, LinkStatus::Found { address });
        assert_eq!(check("/gone").await, LinkStatus::NotFound { status: 404 });
        let before = server.request_count();
        assert!(matches!(check("/loop").await, LinkStatus::Failed(_)));
        assert_eq!(server.request_count() - before, 1 + MAX_REDIRECTS);
        assert!(matches!(check("/out").await, LinkStatus::NotAsked(_)));
        assert!(matches!(check("/file").await, LinkStatus::NotAsked(_)));
        assert!(matches!(check("/bad").await, LinkStatus::Failed(_)));
        assert_eq!(other.request_count(), 0);
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_is_no_broken_link() {
        let server = MockHttpServer::start().unwrap();
        let slow = MockResponse::ok().delay(Duration::from_secs(60));
        server.on("*", "/slow").respond(slow);
        server.on("*", "/reset").respond(MockResponse::reset());
        let http = HttpClient::builder(server.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .attempt_timeout(Duration::from_millis(100))
            .build()
            .unwrap();
        let host = server.addr().to_string();
        let impatient = LinkChecker::new(&http, [host.as_str()]).unwrap();
        let found = impatient.check(&server.url("/slow")).await;
        assert_eq!(found, LinkStatus::TimedOut);
        assert_eq!(found.result(), ValidationResult::Timeout);
        let found = checker(&server).check(&server.url("/reset")).await;
        assert!(matches!(found, LinkStatus::Failed(_)), "{found:?}");
        assert_eq!(found.result(), ValidationResult::Skipped);

        // Its certificate is not trusted by the client of the other server.
        let secure = MockHttpServer::start_tls().unwrap();
        let host = secure.addr().to_string();
        let checker = LinkChecker::new(&http, [host.as_str()]).unwrap();
        let found = checker.check(&secure.url("/")).await;
        assert!(matches!(found, LinkStatus::Failed(_)), "{found:?}");
        assert_eq!(secure.request_count(), 0);
    }

    #[tokio::test]
    async fn only_allowed_hosts_are_asked() {
        let server = MockHttpServer::start().unwrap();
        let http = HttpClient::new(&server.client_options()).unwrap();
        let any = LinkChecker::for_any_host(&http).unwrap();
        let port = server.addr().port();
        for host in [
            "127.0.0.1",
            "2130706433",
            "0x7f.1",
            "localhost",
            "[::1]",
            "u@example.org",
        ] {
            let found = any.check(&format!("http://{host}:{port}/")).await;
            assert!(
                matches!(found, LinkStatus::NotAsked(_)),
                "{host}: {found:?}"
            );
        }
        let found = any.check("urn:uuid:1").await;
        assert!(matches!(found, LinkStatus::NotAsked(_)), "{found:?}");
        for link in ["http://a b/", "no link", "", "https:///path", "http://?q"] {
            let found = any.check(link).await;
            assert!(
                matches!(found, LinkStatus::Malformed(_)),
                "{link}: {found:?}"
            );
        }
        assert_eq!(server.request_count(), 0);
    }

    #[tokio::test]
    async fn a_validator_asks_once_for_each_document() {
        let server = MockHttpServer::start().unwrap();
        server.on("*", "/ns").respond(MockResponse::ok());
        let mut validator = LinkValidator::new();
        for link in ["/ns#a", "/ns#b", "/ns", "/ns#a", "/dead"] {
            validator.add_uri(server.url(link));
        }
        validator.add_uri("http://elsewhere.example/");
        let found = validator.validate_with(&checker(&server)).await;
        assert_eq!(found.len(), 5);
        assert_eq!(asked(&server), ["HEAD /ns", "HEAD /dead", "GET /dead"]);
        assert_eq!(validator.get_broken_links(), [server.url("/dead")]);
        let result = |validator: &LinkValidator, link: &str| validator.get_results()[link];
        let elsewhere = "http://elsewhere.example/";
        assert_eq!(result(&validator, elsewhere), ValidationResult::Skipped);
        assert!(matches!(found[elsewhere], LinkStatus::NotAsked(_)));
        // Looking at the text again does not undo what the server said.
        validator.validate_all();
        for (link, expected) in [
            ("/ns#b", ValidationResult::Valid),
            ("/dead", ValidationResult::Broken),
        ] {
            assert_eq!(result(&validator, &server.url(link)), expected);
        }
    }
}
