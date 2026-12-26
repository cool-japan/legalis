use super::*;
use crate::ldn::NotificationSender;
use crate::remote_hosts::is_public_name;
use chrono::{TimeZone, Utc};
use legalis_net::http::RetryPolicy;
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

struct Host {
    server: MockHttpServer,
    http: HttpClient,
    name: String,
}

/// The HTTP client would repeat a request that failed twice.
fn host() -> Host {
    let server = MockHttpServer::start_tls().unwrap();
    let http = HttpClient::builder(server.client_options())
        .retry_policy(RetryPolicy::new().max_attempts(3))
        .clock(Arc::new(ManualClock::new()))
        .build()
        .unwrap();
    let name = format!("localhost:{}", server.addr().port());
    Host { server, http, name }
}

impl Host {
    fn client(&self) -> LdnClient {
        LdnClient::new(&self.http, [self.name.as_str()]).unwrap()
    }

    fn url(&self, path: &str) -> String {
        format!("https://{}{path}", self.name)
    }

    fn serve(&self, path: &str, response: MockResponse) {
        self.server.on("GET", path).respond(response);
    }

    fn posts(&self) -> usize {
        let requests = self.server.requests();
        requests.iter().filter(|r| r.method() == "POST").count()
    }
}

fn notification() -> Notification {
    let sender = NotificationSender::new().with_default_actor("https://example.org/registry");
    let mut notification = sender
        .notify_update("urn:uuid:1", "https://example.org/statute/1")
        .with_target("https://example.org/dataset")
        .with_summary("Corrected");
    notification.published = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
    notification
}

fn rdf(kind: &str, body: impl Into<String>) -> MockResponse {
    MockResponse::ok()
        .header("content-type", kind)
        .body(body.into())
}

#[test]
fn the_contexts_are_those_of_the_w3c() {
    // Of what www.w3.org served for `Accept: application/ld+json` on
    // 2026-12-25.
    for (url, digest) in [
        (
            "http://www.w3.org/ns/ldp",
            "f29f5e88b353ceca2c9b00b1f957e47f69ccdf4a990133c95d8bc3540f59a620",
        ),
        (
            "https://www.w3.org/ns/activitystreams",
            "a27b78b82f4980963127140d0cb74f0e8f21c0e2b8efd0368232bf9823edff5a",
        ),
    ] {
        let text = context(url).unwrap();
        let own = legalis_crypto::hash::sha256(text.as_bytes()).to_hex();
        assert_eq!(own, digest, "{url}");
    }
    assert!(context("https://example.org/ns/ldp").is_none());
}

/// The two forms of a notification, the triples and the JSON-LD, say the
/// same.
#[test]
fn json_ld_means_what_the_triples_say() {
    let mut custom = notification().with_context("https://example.org/case/1");
    custom.notification_type = NotificationType::Custom("https://example.org/Repeal".into());
    for notification in [notification(), custom] {
        let text = notification.to_json_ld().to_string();
        let read = parse_json_ld_with(&text, "https://example.org/", context).unwrap();
        let prefixes = rdf_io::PrefixMap::new(&crate::Namespaces::default()).unwrap();
        let set = |triples: Vec<Triple>| -> BTreeSet<String> {
            triples
                .iter()
                .map(|t| prefixes.to_model(t).unwrap().to_string())
                .collect()
        };
        let mut own = notification.to_triples();
        // That every one of the types is an Activity follows from the
        // vocabulary; JSON-LD does not repeat it.
        own.retain(
            |t| !matches!(&t.object, RdfValue::Uri(iri) if iri.ends_with("activitystreams#Activity")),
        );
        assert_eq!(set(read), set(own));
    }
}

#[tokio::test]
async fn a_notification_is_delivered_to_the_inbox_of_a_header() {
    let host = host();
    host.serve(
        "/statute/1",
        rdf("text/html", "<html>")
            .header("link", r#"</style.css>; rel="stylesheet""#)
            .header(
                "link",
                r#"</other/>; rel="http://www.w3.org/ns/ldp#inbox"; anchor="/else", <../inbox/>; rel="x http://www.w3.org/ns/ldp#inbox""#,
            ),
    );
    host.server
        .on("POST", "/inbox/")
        .respond(MockResponse::new(201).header("location", "/inbox/7"));
    let delivery = host
        .client()
        .notify(&host.url("/statute/1"), &notification())
        .await
        .unwrap();
    let location = Some(host.url("/inbox/7"));
    assert_eq!(delivery, Delivery::Created { location });
    let requests = host.server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].header("content-type"),
        Some("application/ld+json")
    );
    assert_eq!(requests[1].header("authorization"), None);
    let sent: Value = requests[1].json().unwrap();
    assert_eq!(sent, notification().to_json_ld());
}

#[tokio::test]
async fn an_inbox_is_found_in_every_format() {
    let host = host();
    let here = host.url("/profile");
    let compact = json!({
        "@context": "http://www.w3.org/ns/ldp", "@id": "", "inbox": "/inbox/",
    });
    let turtle = "@prefix ldp: <http://www.w3.org/ns/ldp#> . \
                  <https://example.org/b> ldp:inbox </wrong/> . <> ldp:inbox </inbox/> .";
    let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:ldp="http://www.w3.org/ns/ldp#"><rdf:Description rdf:about="">
        <ldp:inbox rdf:resource="/inbox/"/></rdf:Description></rdf:RDF>"#;
    host.server.on("GET", "/profile").respond_sequence([
        rdf("application/ld+json; charset=utf-8", compact.to_string()),
        rdf("Text/Turtle", turtle),
        rdf("application/rdf+xml", xml),
        rdf(
            "application/n-triples",
            format!("<{here}> <{INBOX}> <{}> .", host.url("/inbox/")),
        ),
    ]);
    let client = host.client();
    for _ in 0..4 {
        let inbox = client.discover_inbox(&here).await.unwrap();
        assert_eq!(inbox, Some(host.url("/inbox/")));
    }
}

#[tokio::test]
async fn a_fragment_has_its_own_inbox() {
    let host = host();
    let turtle = "<> <http://www.w3.org/ns/ldp#inbox> </all/> . \
                  <#me> <http://www.w3.org/ns/ldp#inbox> </me/> .";
    host.serve("/people", rdf("text/turtle", turtle));
    let client = host.client();
    let inbox = client
        .discover_inbox(&host.url("/people#me"))
        .await
        .unwrap();
    assert_eq!(inbox, Some(host.url("/me/")));
    let inbox = client
        .discover_inbox(&host.url("/people#you"))
        .await
        .unwrap();
    assert_eq!(inbox, None);
}

#[tokio::test]
async fn no_inbox_is_not_the_same_as_no_answer() {
    let host = host();
    host.serve(
        "/none",
        rdf(
            "text/turtle",
            "<https://example.org/x> <http://www.w3.org/ns/ldp#inbox> </i/> .",
        ),
    );
    host.serve("/html", rdf("text/html", "<html>"));
    host.serve("/broken", rdf("text/turtle", "<> <"));
    host.serve(
        "/context",
        rdf(
            "application/ld+json",
            r#"{"@context":"https://example.org/c","inbox":"/i/"}"#,
        ),
    );
    host.serve("/gone", MockResponse::new(410));
    let client = host.client();
    let none = client.discover_inbox(&host.url("/none")).await.unwrap();
    assert_eq!(none, None);
    let error = client.notify(&host.url("/none"), &notification()).await;
    assert!(matches!(error, Err(LodError::MissingMetadata(_))));
    let html = client.discover_inbox(&host.url("/html")).await.unwrap_err();
    assert!(html.is_unsupported());
    for path in ["/broken", "/context", "/gone"] {
        let error = client.discover_inbox(&host.url(path)).await.unwrap_err();
        assert!(!error.is_unsupported(), "{path}: {error}");
    }
    assert_eq!(host.posts(), 0);
}

#[tokio::test]
async fn only_an_acknowledgement_is_a_delivery() {
    let host = host();
    host.server.on("POST", "/inbox/").respond_sequence([
        MockResponse::new(202),
        MockResponse::new(201),
        MockResponse::ok(),
        MockResponse::new(403),
        MockResponse::new(307).header("location", "/elsewhere/"),
        MockResponse::new(503),
        MockResponse::close(),
    ]);
    let client = host.client();
    let inbox = host.url("/inbox/");
    let mut answers = Vec::new();
    for sent in 1..=7 {
        answers.push(client.send(&inbox, &notification()).await);
        assert_eq!(host.posts(), sent, "each is sent once");
    }
    assert_eq!(*answers[0].as_ref().unwrap(), Delivery::Accepted);
    let created = Delivery::Created { location: None };
    assert_eq!(*answers[1].as_ref().unwrap(), created);
    let unknown: Vec<bool> = answers[2..]
        .iter()
        .map(|answer| answer.as_ref().unwrap_err().is_outcome_unknown())
        .collect();
    assert_eq!(unknown, [true, false, false, false, true]);
}

#[tokio::test]
async fn an_inbox_elsewhere_is_not_asked() {
    let host = host();
    let here = host.url("/r");
    let inboxes = [
        "https://other.example/inbox/".to_string(),
        format!("https://127.0.0.1:{}/inbox/", host.server.addr().port()),
        format!("https://user@{}/inbox/", host.name),
        format!("http://{}/inbox/", host.name),
        "file:///etc/hosts".to_string(),
    ];
    let count = inboxes.len();
    host.server
        .on("GET", "/r")
        .respond_sequence(inboxes.map(|inbox| {
            MockResponse::ok().header("link", &format!("<{inbox}>; rel=\"{INBOX}\""))
        }));
    for _ in 0..count {
        assert!(host.client().notify(&here, &notification()).await.is_err());
    }
    assert_eq!(host.server.request_count(), count, "only the resource");

    let any = LdnClient::for_any_host(&host.http).unwrap();
    let port = host.server.addr().port();
    for address in [
        "127.0.0.1",
        "127.1",
        "0x7f000001",
        "[::1]",
        "localhost",
        "a.LOCALHOST.",
    ] {
        let inbox = format!("https://{address}:{port}/inbox/");
        let error = any.send(&inbox, &notification()).await.unwrap_err();
        assert!(
            error.to_string().contains("not allowed"),
            "{address}: {error}"
        );
    }
    assert_eq!(host.server.request_count(), count);
    assert!(is_public_name("law.example.org:8443") && is_public_name("example.org"));
}

#[tokio::test]
async fn what_is_no_iri_is_not_sent() {
    let host = host();
    let client = host.client();
    let inbox = host.url("/inbox/");
    let sender = NotificationSender::new();
    let mut custom = notification();
    custom.notification_type = NotificationType::Custom("Repeal".into());
    for wrong in [
        sender.notify_create("n1", "https://example.org/s"),
        sender.notify_create("", "statute 1"),
        notification().with_actor("me"),
        custom,
    ] {
        let error = client.send(&inbox, &wrong).await.unwrap_err();
        assert!(matches!(error, LodError::InvalidUri(_)));
    }
    assert_eq!(host.server.request_count(), 0);
    host.server
        .on("POST", "/inbox/")
        .respond(MockResponse::new(202));
    let anonymous = sender.notify_create("", "https://example.org/s");
    assert!(client.send(&inbox, &anonymous).await.is_ok());
}

#[tokio::test]
async fn a_token_goes_only_to_its_host() {
    let host = host();
    host.server
        .on("POST", "/inbox/")
        .respond(MockResponse::new(202));
    let inbox = host.url("/inbox/");
    let own = host.client().with_bearer_token(&host.name, "secret-1");
    let other = host.client().with_bearer_token("other.example", "secret-2");
    assert!(!format!("{own:?}").contains("secret-1"));
    own.send(&inbox, &notification()).await.unwrap();
    other.send(&inbox, &notification()).await.unwrap();
    let requests = host.server.requests();
    assert_eq!(requests[0].header("authorization"), Some("Bearer secret-1"));
    assert_eq!(requests[1].header("authorization"), None);

    let server = MockHttpServer::start().unwrap();
    server.on("POST", "/i").respond(MockResponse::new(202));
    let http = HttpClient::new(&server.client_options()).unwrap();
    let name = server.addr().to_string();
    let plain = LdnClient::new(&http, [name.as_str()])
        .unwrap()
        .with_bearer_token(&name, "secret-3");
    assert!(
        plain
            .send(&server.url("/i"), &notification())
            .await
            .is_err()
    );
    let plain = plain.allow_plain_http();
    plain
        .send(&server.url("/i"), &notification())
        .await
        .unwrap();
    assert_eq!(server.requests()[0].header("authorization"), None);
}

#[tokio::test]
async fn an_inbox_is_listed_and_read() {
    let host = host();
    let listing = json!({
        "@context": "http://www.w3.org/ns/ldp",
        "@id": host.url("/inbox/"),
        "contains": ["1", host.url("/inbox/2"), "1"],
    });
    host.serve("/inbox/", rdf("application/ld+json", listing.to_string()));
    let sent = notification().to_json_ld().to_string();
    host.serve("/inbox/1", rdf("application/ld+json", sent));
    let client = host.client();
    let listed = client.list(&host.url("/inbox/")).await.unwrap();
    assert_eq!(listed, [host.url("/inbox/1"), host.url("/inbox/2")]);
    let read = client.read(&listed[0]).await.unwrap();
    let about = "https://www.w3.org/ns/activitystreams#object";
    assert_eq!(
        objects(&read, &["urn:uuid:1"], about),
        ["https://example.org/statute/1"]
    );
    let missing = client.read(&listed[1]).await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn a_malformed_link_does_not_hide_the_inbox() {
    let host = host();
    let turtle = || {
        rdf(
            "text/turtle",
            "<> <http://www.w3.org/ns/ldp#inbox> </body/> .",
        )
    };
    host.server.on("GET", "/r").respond_sequence([
        // An anchor that is no address, of another link and of an inbox.
        turtle().header("link", "</a>; rel=stylesheet; anchor=\"http://[\""),
        turtle().header(
            "link",
            &format!("</a>; rel=\"{INBOX}\"; anchor=\"http://[\", </head/>; rel=\"{INBOX}\""),
        ),
        turtle().header("link", &format!("<http://[>; rel=\"{INBOX}\"")),
    ]);
    let client = host.client();
    for expected in ["/body/", "/head/", "/body/"] {
        let inbox = client.discover_inbox(&host.url("/r")).await.unwrap();
        assert_eq!(inbox, Some(host.url(expected)));
    }
    let accept = host.server.requests()[0]
        .header("accept")
        .map(str::to_string);
    assert!(
        accept.unwrap().ends_with("*/*;q=0.1"),
        "HTML has headers too"
    );
}

#[tokio::test]
async fn a_named_graph_is_not_what_the_document_says() {
    let host = host();
    let document = json!({
        "@context": "http://www.w3.org/ns/ldp",
        "@id": "urn:g",
        "@graph": [{ "@id": host.url("/r"), "inbox": "/inbox/", "contains": "/1" }],
    });
    host.serve("/r", rdf("application/ld+json", document.to_string()));
    let client = host.client();
    let here = host.url("/r");
    assert!(
        client
            .discover_inbox(&here)
            .await
            .unwrap_err()
            .is_unsupported()
    );
    assert!(client.list(&here).await.unwrap_err().is_unsupported());
    assert!(client.read(&here).await.unwrap_err().is_unsupported());
}
