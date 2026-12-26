//! Sending and reading Linked Data Notifications over HTTPS (feature `ldn`).
//!
//! [`LdnClient`] is a sender and a consumer in the sense of the W3C
//! recommendation *Linked Data Notifications*: it finds the inbox a resource
//! advertises, delivers notifications to it, and lists and reads what an
//! inbox contains. The third role, the receiver, is a web server; this crate
//! has none.
//!
//! The inbox of a resource is whatever the server of that resource says, so
//! delivering a notification sends a request to an address somebody else
//! chose. The client therefore asks only the hosts you list, for resources,
//! inboxes and notifications alike. [`LdnClient::for_any_host`] asks every
//! host with a public looking name; such a name may still lead into your own
//! network.
//!
//! ```no_run
//! use legalis_lod::ldn::NotificationSender;
//! use legalis_lod::ldn_client::{Delivery, LdnClient};
//! use legalis_net::http::{HttpClient, HttpClientOptions};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let http = HttpClient::new(&HttpClientOptions::new())?;
//! let client = LdnClient::new(&http, ["law.example.org", "inbox.example.org"])?;
//! let sender = NotificationSender::new().with_default_actor("https://example.org/registry");
//! let statute = "https://law.example.org/statute/1";
//! let notification = sender.notify_update("urn:uuid:ba2a4e9d-2c3e-4a1e-9b1c-0f6d9a3a7f10", statute);
//! match client.notify(statute, &notification).await? {
//!     Delivery::Created { location } => println!("kept as {location:?}"),
//!     _ => println!("accepted, not processed yet"),
//! }
//! # Ok(())
//! # }
//! ```

mod link;
#[cfg(test)]
mod tests;

use crate::ldn::{Notification, NotificationType};
use crate::rdf_io::{self, parse_json_ld_with};
use crate::remote_hosts::{Hosts, resolve, without_fragment};
use crate::{LodError, LodResult, RdfFormat, RdfValue, Triple};
use legalis_net::NetError;
use legalis_net::http::{HttpClient, Request, Response};
use std::collections::BTreeMap;
use std::fmt;

const INBOX: &str = "http://www.w3.org/ns/ldp#inbox";
const CONTAINS: &str = "http://www.w3.org/ns/ldp#contains";

/// Most bytes of an answer.
const MAX_RESPONSE_BYTES: u64 = 4 << 20;

/// What is asked for, the formats without contexts first. Any other type may
/// still come with a header that names the inbox.
const ACCEPT: &str = "text/turtle, application/n-triples;q=0.9, application/ld+json;q=0.8, \
                      application/rdf+xml;q=0.7, */*;q=0.1";

/// The contexts that documents about notifications name: copies of what
/// `www.w3.org` serves (Copyright World Wide Web Consortium, W3C Software and
/// Document License).
fn context(url: &str) -> Option<&'static str> {
    let name = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    match name.strip_suffix(".jsonld").unwrap_or(name) {
        "www.w3.org/ns/ldp" => Some(include_str!("ldn_client/contexts/ldp.jsonld")),
        "www.w3.org/ns/activitystreams" => {
            Some(include_str!("ldn_client/contexts/activitystreams.jsonld"))
        }
        _ => None,
    }
}

/// What a receiver did with a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Delivery {
    /// It keeps the notification (`201 Created`).
    Created {
        /// Where. The recommendation requires receivers to say so.
        location: Option<String>,
    },
    /// It will process the notification later (`202 Accepted`); whether that
    /// succeeds is not known.
    Accepted,
}

/// Finds inboxes, delivers notifications to them and reads them.
///
/// Redirects are not followed. Reading is repeated as the retry policy of the
/// HTTP client says; a notification is sent once.
#[derive(Clone)]
pub struct LdnClient {
    http: HttpClient,
    hosts: Hosts,
    plain_http: bool,
    /// Bearer tokens by host.
    tokens: BTreeMap<String, String>,
}

impl fmt::Debug for LdnClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdnClient")
            .field("hosts", &self.hosts)
            .field("plain_http", &self.plain_http)
            .field("tokens_for", &self.tokens.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn failed(error: NetError) -> LodError {
    let text = format!("LDN: {error}");
    if error.is_not_configured() {
        LodError::not_configured(text)
    } else {
        LodError::SerializationError(text)
    }
}

fn failed_to_send(error: NetError) -> LodError {
    if error.is_outcome_unknown() {
        LodError::outcome_unknown(format!("LDN: the notification may be delivered: {error}"))
    } else {
        failed(error)
    }
}

fn refused(what: impl fmt::Display) -> LodError {
    LodError::SerializationError(format!("LDN: {what}"))
}

/// The format a `Content-Type` names; plain text and JSON are not taken for
/// RDF.
fn format_of(content_type: &str) -> Option<RdfFormat> {
    let essence = content_type.split(';').next().unwrap_or_default();
    match essence.trim().to_ascii_lowercase().as_str() {
        "text/turtle" => Some(RdfFormat::Turtle),
        "application/n-triples" => Some(RdfFormat::NTriples),
        "application/ld+json" => Some(RdfFormat::JsonLd),
        "application/rdf+xml" => Some(RdfFormat::RdfXml),
        _ => None,
    }
}

/// The statements of an answer.
fn read(response: &Response, base: &str) -> LodResult<Vec<Triple>> {
    let kind = response.header("content-type").unwrap_or_default();
    let format = format_of(kind)
        .ok_or_else(|| LodError::unsupported(format!("LDN: reading the type {kind:?} as RDF")))?;
    let text = response.text().map_err(failed)?;
    match format {
        RdfFormat::JsonLd => parse_json_ld_with(&text, base, context),
        format => rdf_io::parse(format, &text, Some(base)),
    }
}

/// The IRIs a statement about `subject` with `predicate` names, in order and
/// without repetitions.
fn objects(triples: &[Triple], subjects: &[&str], predicate: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for triple in triples {
        if triple.predicate == predicate
            && subjects.contains(&triple.subject.as_str())
            && let RdfValue::Uri(iri) = &triple.object
            && !found.contains(iri)
        {
            found.push(iri.clone());
        }
    }
    found
}

/// Refuses a notification that JSON-LD would read otherwise than it is
/// meant.
fn check(notification: &Notification) -> LodResult<()> {
    let mut iris = vec![&notification.object];
    // An empty identifier leaves it to the receiver to give one.
    iris.extend(Some(&notification.id).filter(|id| !id.is_empty()));
    iris.extend(&notification.actor);
    iris.extend(&notification.target);
    iris.extend(&notification.context);
    if let NotificationType::Custom(kind) = &notification.notification_type {
        iris.push(kind);
    }
    iris.into_iter()
        .try_for_each(|iri| crate::iri::checked_iri(iri).map(drop))
}

impl LdnClient {
    fn with(http: &HttpClient, hosts: Hosts) -> LodResult<Self> {
        Ok(Self {
            http: http.without_redirects().map_err(failed)?,
            hosts,
            plain_http: false,
            tokens: BTreeMap::new(),
        })
    }

    /// A client that asks only these hosts, each written as in a URL
    /// (`example.org` or `example.org:8443`).
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the HTTP client cannot be made.
    pub fn new<'a>(http: &HttpClient, hosts: impl IntoIterator<Item = &'a str>) -> LodResult<Self> {
        Self::with(http, Hosts::listed(hosts))
    }

    /// A client that asks whichever host a resource or inbox names, except
    /// IP addresses and `localhost`. Use it only where a request to any host
    /// with a name, those of your own network included, does no harm.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn for_any_host(http: &HttpClient) -> LodResult<Self> {
        Self::with(http, Hosts::AnyWithName)
    }

    /// Also asks over HTTP without TLS, where anybody on the way can read
    /// and change what is sent and answered. Tokens are not sent that way.
    #[must_use]
    pub fn allow_plain_http(mut self) -> Self {
        self.plain_http = true;
        self
    }

    /// Authenticates to one host with a bearer token.
    #[must_use]
    pub fn with_bearer_token(mut self, host: &str, token: impl Into<String>) -> Self {
        self.tokens.insert(host.to_ascii_lowercase(), token.into());
        self
    }

    /// Checks where a request goes, and authenticates it.
    fn prepared(&self, request: Request) -> LodResult<Request> {
        let secure = request.url().starts_with("https://");
        if !secure && !self.plain_http {
            return Err(refused("the address is not one of https"));
        }
        let host = self.hosts.allowed(request.url()).map_err(refused)?;
        let token = self.tokens.get(host).filter(|_| secure);
        let request = request.max_response_bytes(MAX_RESPONSE_BYTES);
        match token {
            Some(token) => request.bearer_auth(token).map_err(failed),
            None => Ok(request),
        }
    }

    /// Fetches a document. Returns the address without its fragment, as it
    /// was asked for, and the answer.
    async fn get(&self, url: &str) -> LodResult<(String, Response)> {
        let request = Request::get(url)
            .and_then(|request| request.header("accept", ACCEPT))
            .map_err(failed)?;
        let request = self.prepared(request)?;
        let address = without_fragment(request.url()).to_string();
        let response = self.http.send(request).await.map_err(failed)?;
        Ok((address, response))
    }

    /// Finds the inbox of a resource: first in the `Link` headers of the
    /// answer for it, then in its RDF. When there are several, the first is
    /// returned. `None` when the resource advertises none.
    ///
    /// # Errors
    ///
    /// When the resource cannot be fetched, its host is not allowed, or no
    /// header names an inbox and the answer is not RDF
    /// ([`LodError::is_unsupported`]; RDF in HTML is not read) or not valid.
    pub async fn discover_inbox(&self, resource: &str) -> LodResult<Option<String>> {
        let (address, response) = self.get(resource).await?;
        for header in response.headers().get_all("link") {
            for link in link::parse(header) {
                // A link that cannot be resolved leads nowhere; the next one or
                // the document itself may.
                let here = link.anchor.as_ref().is_none_or(|anchor| {
                    resolve(&address, anchor).is_ok_and(|about| about == address)
                });
                if here
                    && link.has_relation(INBOX)
                    && let Ok(inbox) = resolve(&address, &link.target)
                {
                    return Ok(Some(inbox));
                }
            }
        }
        let triples = read(&response, &address)?;
        let subject = match resource.split_once('#') {
            Some((_, fragment)) => format!("{address}#{fragment}"),
            None => address,
        };
        let inboxes = objects(&triples, &[resource, &subject], INBOX);
        Ok(inboxes.into_iter().next())
    }

    /// Delivers a notification to an inbox, as JSON-LD.
    ///
    /// # Errors
    ///
    /// - [`LodError::InvalidUri`] when an identifier of the notification is
    ///   no absolute IRI (the identifier of the notification itself may be
    ///   empty: the receiver then gives it one); nothing is sent;
    /// - an error of [`LodError::is_outcome_unknown`] when the notification
    ///   may have been delivered: the answer was lost, or was neither `201`
    ///   nor `202` but of success. Sending it again may deliver it twice;
    /// - another one when the host is not allowed, cannot be reached or
    ///   refuses the notification.
    pub async fn send(&self, inbox: &str, notification: &Notification) -> LodResult<Delivery> {
        check(notification)?;
        let body = serde_json::to_vec(&notification.to_json_ld())
            .map_err(|e| LodError::SerializationError(e.to_string()))?;
        let request = Request::post(inbox)
            .and_then(|request| request.body(body, "application/ld+json"))
            .map_err(failed)?
            .idempotent(false);
        let request = self.prepared(request)?;
        let address = without_fragment(request.url()).to_string();
        let response = self.http.send(request).await.map_err(failed_to_send)?;
        match response.status() {
            // A place that cannot be read does not undo the delivery.
            201 => Ok(Delivery::Created {
                location: response
                    .header("location")
                    .and_then(|place| resolve(&address, place).ok()),
            }),
            202 => Ok(Delivery::Accepted),
            status => Err(LodError::outcome_unknown(format!(
                "LDN: {address} answered {status}, which no inbox does"
            ))),
        }
    }

    /// Delivers a notification to the inbox of a resource.
    ///
    /// # Errors
    ///
    /// As [`Self::discover_inbox`] and [`Self::send`], and
    /// [`LodError::MissingMetadata`] when the resource advertises no inbox.
    pub async fn notify(&self, resource: &str, notification: &Notification) -> LodResult<Delivery> {
        check(notification)?;
        let inbox = self.discover_inbox(resource).await?.ok_or_else(|| {
            LodError::MissingMetadata(format!("LDN: {resource} advertises no inbox"))
        })?;
        self.send(&inbox, notification).await
    }

    /// Lists the addresses of the notifications in an inbox.
    ///
    /// # Errors
    ///
    /// When the inbox cannot be fetched, its host is not allowed, or the
    /// answer is not valid RDF.
    pub async fn list(&self, inbox: &str) -> LodResult<Vec<String>> {
        let (address, response) = self.get(inbox).await?;
        let triples = read(&response, &address)?;
        Ok(objects(&triples, &[inbox, &address], CONTAINS))
    }

    /// Reads one notification. Whoever can write to the inbox decides what
    /// it says. Members of a JSON-LD document that its contexts do not
    /// define are not among the statements.
    ///
    /// # Errors
    ///
    /// As [`Self::list`].
    pub async fn read(&self, notification: &str) -> LodResult<Vec<Triple>> {
        let (address, response) = self.get(notification).await?;
        read(&response, &address)
    }
}
