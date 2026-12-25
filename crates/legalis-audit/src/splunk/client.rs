//! Sending events to a Splunk HTTP Event Collector.

use super::SplunkExporter;
use crate::net_export;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{HttpClient, Request};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

/// Largest request body (HEC's own default limit is far higher; small
/// requests keep one refused batch small).
const MAX_BATCH_BYTES: usize = 1_000_000;

const EVENT_PATH: &str = "/services/collector/event";
const COLLECTOR_PATH: &str = "/services/collector";

/// How to wait for the indexers ([`SplunkExporter::with_indexer_acknowledgement`]).
#[derive(Debug, Clone)]
pub(super) struct Acknowledgement {
    channel: Uuid,
    wait: Duration,
    poll: Duration,
}

/// What a send delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SplunkDelivery {
    /// Events that HEC accepted.
    pub events: usize,
    /// Requests sent (one per batch).
    pub requests: usize,
    /// Whether the indexers acknowledged every batch (`false` when
    /// acknowledgement was not asked for).
    pub indexer_acknowledged: bool,
}

#[derive(serde::Deserialize)]
struct HecAnswer {
    code: i64,
    #[serde(default)]
    text: String,
    /// Written `ackId` by HEC and `ackID` in Splunk's documentation, as a
    /// number or a string.
    #[serde(default, alias = "ackID", rename = "ackId")]
    ack_id: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct AckAnswer {
    acks: HashMap<String, bool>,
}

impl SplunkExporter {
    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// The limit of one request (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.http.attempt_timeout = timeout;
        self
    }

    /// Waits for indexer acknowledgement: every request carries `channel`
    /// (any GUID, one per client), and a send returns only after HEC
    /// reported all batches as acknowledged, asking every `poll` for at most
    /// `wait`. When that does not happen in time the error is
    /// outcome-unknown.
    #[must_use]
    pub fn with_indexer_acknowledgement(
        mut self,
        channel: Uuid,
        wait: Duration,
        poll: Duration,
    ) -> Self {
        self.acknowledgement = Some(Acknowledgement {
            channel,
            wait,
            poll,
        });
        self
    }

    /// The collector's base (`.../services/collector`) from the configured
    /// URL, which may name the event endpoint, the collector or only the
    /// host.
    fn collector_url(&self) -> AuditResult<String> {
        let url = net_export::endpoint(&self.config.hec_url, false, "Splunk HEC")?;
        let base = url
            .strip_suffix(EVENT_PATH)
            .or_else(|| url.strip_suffix(COLLECTOR_PATH))
            .unwrap_or(&url);
        Ok(format!("{base}{COLLECTOR_PATH}"))
    }

    fn authorization(&self) -> AuditResult<String> {
        let token = self.config.hec_token.trim();
        if token.is_empty() {
            return Err(AuditError::not_configured("Splunk HEC token"));
        }
        Ok(format!("Splunk {token}"))
    }

    /// Sends `records` to the collector, blocking the calling thread (also
    /// inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`SplunkExporter::send_async`].
    pub fn send(&self, records: &[AuditRecord]) -> AuditResult<SplunkDelivery> {
        net_export::block_on(|| self.send_async(records))
    }

    /// Sends `records` to the collector.
    ///
    /// # Errors
    ///
    /// A not-configured error without a URL or token;
    /// [`AuditError::ExportError`] for a refused batch (an invalid token, a
    /// wrong index, a busy server) and an answer that is not HEC's; an
    /// outcome-unknown error ([`AuditError::is_outcome_unknown`]) when a
    /// batch may or may not have been accepted, or was accepted and not
    /// acknowledged in time. Nothing is retried: HEC does not de-duplicate.
    /// When an error follows accepted batches, its message says how many
    /// events those held.
    pub async fn send_async(&self, records: &[AuditRecord]) -> AuditResult<SplunkDelivery> {
        let authorization = self.authorization()?;
        let collector = self.collector_url()?;
        let events = self.export_records(records)?;
        let client = self.http.client()?;
        let mut delivered = SplunkDelivery {
            events: 0,
            requests: 0,
            indexer_acknowledged: false,
        };
        let mut ack_ids = Vec::new();
        for (body, count) in batches(&events) {
            match self
                .send_batch(&client, &collector, &authorization, body)
                .await
            {
                Ok(id) => ack_ids.extend(id),
                Err(e) => {
                    return Err(net_export::after_delivering(
                        e,
                        delivered.events,
                        delivered.requests,
                    ));
                }
            }
            delivered.events += count;
            delivered.requests += 1;
        }
        if let Some(ack) = &self.acknowledgement {
            wait_for_acks(&client, &collector, &authorization, ack, ack_ids).await?;
            delivered.indexer_acknowledged = true;
        }
        Ok(delivered)
    }

    async fn send_batch(
        &self,
        client: &HttpClient,
        collector: &str,
        authorization: &str,
        body: String,
    ) -> AuditResult<Option<String>> {
        let mut request = Request::post(&format!("{collector}/event"))?
            .header("Authorization", authorization)?
            .body(body.into_bytes(), "application/json")?;
        if let Some(ack) = &self.acknowledgement {
            request = request.header("X-Splunk-Request-Channel", &ack.channel.to_string())?;
        }
        let response = client
            .send(request)
            .await
            .map_err(|e| net_export::classify(e, false, "Splunk HEC"))?;
        let answer: HecAnswer = response.json().map_err(|_| {
            AuditError::outcome_unknown("Splunk HEC: the answer is not a HEC answer")
        })?;
        if answer.code != 0 {
            return Err(AuditError::ExportError(format!(
                "Splunk HEC: refused (code {}): {}",
                answer.code,
                net_export::one_line(&answer.text, 200)
            )));
        }
        if self.acknowledgement.is_none() {
            return Ok(None);
        }
        match answer.ack_id {
            Some(serde_json::Value::Number(n)) => Ok(Some(n.to_string())),
            Some(serde_json::Value::String(s)) if !s.is_empty() => Ok(Some(s)),
            _ => Err(AuditError::ExportError(
                "Splunk HEC accepted the events without an acknowledgement id: indexer \
                 acknowledgement is not enabled for this token"
                    .into(),
            )),
        }
    }
}

/// Newline-separated events, at most [`MAX_BATCH_BYTES`] per body unless a
/// single event is larger.
fn batches(events: &[String]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for event in events {
        match out.last_mut() {
            Some((body, count)) if body.len() + event.len() < MAX_BATCH_BYTES => {
                body.push('\n');
                body.push_str(event);
                *count += 1;
            }
            _ => out.push((event.clone(), 1)),
        }
    }
    out
}

async fn wait_for_acks(
    client: &HttpClient,
    collector: &str,
    authorization: &str,
    ack: &Acknowledgement,
    mut open: Vec<String>,
) -> AuditResult<()> {
    let url = format!("{collector}/ack?channel={}", ack.channel);
    let unknown = |left: usize, why: &str| {
        AuditError::outcome_unknown(format!(
            "Splunk HEC accepted the events but {left} batches are not acknowledged: {why}"
        ))
    };
    let started = tokio::time::Instant::now();
    while !open.is_empty() {
        let ids: Vec<serde_json::Value> = open
            .iter()
            .map(|id| {
                id.parse::<u64>()
                    .map_or_else(|_| id.clone().into(), Into::into)
            })
            .collect();
        let request = Request::post(&url)?
            .header("Authorization", authorization)?
            .header("X-Splunk-Request-Channel", &ack.channel.to_string())?
            .json(&serde_json::json!({ "acks": ids }))?;
        let answer = client
            .send(request)
            .await
            .and_then(|r| r.json::<AckAnswer>())
            .map_err(|e| unknown(open.len(), &e.to_string()))?;
        // An id is reported as true once and then forgotten by HEC, so it is
        // dropped here as soon as it was seen.
        open.retain(|id| answer.acks.get(id) != Some(&true));
        if open.is_empty() {
            break;
        }
        if started.elapsed() + ack.poll > ack.wait {
            return Err(unknown(open.len(), "no acknowledgement in time"));
        }
        tokio::time::sleep(ack.poll).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::SplunkConfig;
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer) -> SplunkExporter {
        SplunkExporter::new(
            SplunkConfig::new(server.url("/services/collector/event"), "tok-1".into())
                .with_index("audit".into()),
        )
        .with_http_options(server.client_options())
        .with_attempt_timeout(Duration::from_secs(5))
    }

    fn ok() -> MockResponse {
        MockResponse::text(200, r#"{"text":"Success","code":0}"#)
    }

    #[test]
    fn events_are_posted_with_the_token() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/services/collector/event").respond(ok());
        let records = [sample(1), sample(2)];
        let sent = exporter(&server).send(&records)?;
        assert_eq!((sent.events, sent.requests), (2, 1));
        assert!(!sent.indexer_acknowledged);
        let request = &server.requests()[0];
        assert_eq!(request.header("authorization"), Some("Splunk tok-1"));
        let body = request.body_text();
        let events: Vec<serde_json::Value> = body
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(events[1]["event"]["id"], records[1].id.to_string());
        assert_eq!(events[0]["index"], "audit");
        let time = events[0]["time"].as_f64().ok_or("time")?;
        assert_eq!(
            (time * 1000.0).round() as i64,
            records[0].timestamp.timestamp_millis()
        );
        Ok(())
    }

    #[test]
    fn refusals_and_strange_answers_are_errors() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/services/collector/event")
            .respond_sequence([
                MockResponse::text(403, r#"{"text":"Invalid token","code":4}"#),
                MockResponse::text(200, r#"{"text":"Incorrect index","code":7}"#),
                MockResponse::text(200, "<html>login</html>"),
                MockResponse::text(500, "boom"),
            ]);
        let e = exporter(&server);
        let refused = e.send(&[sample(1)]).err().ok_or("403")?;
        assert!(refused.to_string().contains("403") && !refused.is_outcome_unknown());
        let code = e.send(&[sample(1)]).err().ok_or("code 7")?;
        assert!(code.to_string().contains("code 7"), "{code}");
        for _ in 0..2 {
            assert!(e.send(&[sample(1)]).is_err_and(|e| e.is_outcome_unknown()));
        }
        assert_eq!(server.request_count(), 4, "nothing is retried");
        Ok(())
    }

    #[test]
    fn missing_settings_are_not_configured() {
        for (url, token) in [("", "t"), ("https://splunk.example:8088", "")] {
            let e = SplunkExporter::new(SplunkConfig::new(url.into(), token.into()));
            assert!(e.send(&[sample(1)]).is_err_and(|e| e.is_not_configured()));
        }
        let plain = SplunkExporter::new(SplunkConfig::new("http://s.example".into(), "t".into()));
        assert!(plain.send(&[sample(1)]).is_err(), "no token over http");
    }

    #[test]
    fn indexer_acknowledgement_is_awaited() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/services/collector/event")
            .respond(MockResponse::text(
                200,
                r#"{"text":"Success","code":0,"ackId":7}"#,
            ));
        server
            .on("POST", "/services/collector/ack")
            .respond_sequence([
                MockResponse::text(200, r#"{"acks":{"7":false}}"#),
                MockResponse::text(200, r#"{"acks":{"7":true}}"#),
            ]);
        let channel = Uuid::from_u128(42);
        let e = exporter(&server).with_indexer_acknowledgement(
            channel,
            Duration::from_secs(5),
            Duration::from_millis(1),
        );
        assert!(e.send(&[sample(1)])?.indexer_acknowledged);
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[0].header("x-splunk-request-channel"),
            Some(channel.to_string().as_str())
        );
        assert_eq!(requests[1].body_text(), r#"{"acks":[7]}"#);
        assert_eq!(
            requests[1].query(),
            Some(format!("channel={channel}").as_str())
        );
        Ok(())
    }

    #[test]
    fn a_missing_acknowledgement_is_not_a_success() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/services/collector/event")
            .respond_sequence([
                MockResponse::text(200, r#"{"text":"Success","code":0,"ackID":"3"}"#),
                ok(),
            ]);
        server
            .on("POST", "/services/collector/ack")
            .respond(MockResponse::text(200, r#"{"acks":{"3":false}}"#));
        let e = exporter(&server).with_indexer_acknowledgement(
            Uuid::from_u128(1),
            Duration::from_millis(20),
            Duration::from_millis(5),
        );
        assert!(e.send(&[sample(1)]).is_err_and(|e| e.is_outcome_unknown()));
        let disabled = e.send(&[sample(1)]).err().ok_or("no id")?;
        assert!(disabled.to_string().contains("not enabled"));
        Ok(())
    }

    #[test]
    fn a_lost_second_batch_tells_what_was_accepted() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/services/collector/event")
            .respond_sequence([ok(), MockResponse::reset()]);
        let big = |n| {
            let mut record = sample(n);
            record
                .context
                .attributes
                .insert("note".into(), "x".repeat(600_000));
            record
        };
        let err = exporter(&server)
            .send(&[big(1), big(2)])
            .err()
            .ok_or("no error")?;
        assert!(err.is_outcome_unknown(), "{err}");
        assert!(err.to_string().contains("1 entries in 1 earlier"), "{err}");
        assert_eq!(server.request_count(), 2);
        Ok(())
    }

    #[test]
    fn batches_are_bounded() {
        let events = vec!["x".repeat(400_000); 5];
        let sizes: Vec<usize> = batches(&events).iter().map(|b| b.1).collect();
        assert_eq!(sizes, [2, 2, 1]);
    }
}
