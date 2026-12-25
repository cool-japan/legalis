//! The network destinations of [`super::ReportDeliverer`] (feature `net`).

use super::client::{Failure, Payload, ReportDeliverer, SLACK_INLINE_LIMIT, TEAMS_INLINE_LIMIT};
use super::{DeliveryDestination, HttpMethod, WebhookAuth};
use crate::AuditError;
use legalis_net::http::{HttpClient, Method, Request, RetryPolicy};
use legalis_net::{NetError, TransportKind};
use std::collections::HashMap;
use std::sync::Arc;

type Outcome = Result<(String, HashMap<String, String>), Failure>;

pub(super) async fn send(
    deliverer: &ReportDeliverer,
    payload: &Payload,
    destination: &DeliveryDestination,
) -> Outcome {
    match destination {
        DeliveryDestination::LocalFile { .. } => Err(Failure::Stop(AuditError::ExportError(
            "local files are written by the deliverer itself".into(),
        ))),
        DeliveryDestination::Email {
            to,
            cc,
            subject,
            body,
            smtp_server,
            smtp_port,
            username,
            password,
        } => {
            let email = Email {
                to,
                cc: cc.as_deref().unwrap_or_default(),
                subject,
                body,
                server: smtp_server,
                port: *smtp_port,
                username: username.as_deref(),
                password: password.as_deref(),
            };
            send_email(deliverer, payload, &email).await
        }
        DeliveryDestination::S3 {
            bucket,
            key_prefix,
            region,
            endpoint,
            access_key,
            secret_key,
        } => {
            let s3 = S3Target {
                bucket,
                key_prefix,
                region,
                endpoint: endpoint.as_deref(),
                access_key,
                secret_key,
            };
            send_s3(deliverer, payload, &s3).await
        }
        DeliveryDestination::Webhook {
            url,
            method,
            headers,
            authentication,
        } => {
            send_webhook(
                deliverer,
                payload,
                url,
                method,
                headers,
                authentication.as_ref(),
            )
            .await
        }
        DeliveryDestination::Slack {
            webhook_url,
            channel,
            username,
            icon_emoji,
        } => {
            send_slack(
                deliverer,
                payload,
                webhook_url,
                channel.as_deref(),
                username.as_deref(),
                icon_emoji.as_deref(),
            )
            .await
        }
        DeliveryDestination::Teams { webhook_url } => {
            send_teams(deliverer, payload, webhook_url).await
        }
    }
}

// ---------------------------------------------------------------------------
// Failure classification
// ---------------------------------------------------------------------------

/// Statuses that mean "not processed, try later" for any request.
fn is_not_processed_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 503)
}

/// Classify an HTTP failure. `idempotent`: repeating the request cannot
/// deliver the report twice (S3 `PutObject`, `PUT`, a signed webhook with
/// an idempotency key).
pub(crate) fn classify_http(err: NetError, idempotent: bool, what: &str) -> Failure {
    let retry_unknown = |err: NetError| {
        if idempotent {
            Failure::Retry(AuditError::from(err))
        } else {
            Failure::Stop(AuditError::outcome_unknown(format!("{what}: {err}")))
        }
    };
    match err {
        NetError::Status { status, .. } if is_not_processed_status(status) => {
            Failure::Retry(AuditError::from(err))
        }
        NetError::Status { status, .. } if (500..=599).contains(&status) && idempotent => {
            Failure::Retry(AuditError::from(err))
        }
        NetError::Transport {
            kind: TransportKind::Connect,
            ..
        } => Failure::Retry(AuditError::from(err)),
        NetError::RetryExhausted { last, .. } => classify_http(*last, idempotent, what),
        err if err.is_outcome_unknown() => retry_unknown(err),
        other => Failure::Stop(AuditError::from(other)),
    }
}

/// SMTP steps after which nothing can have been accepted.
const SMTP_STEPS_BEFORE_DATA: [&str; 10] = [
    "connect",
    "TLS handshake",
    "greeting",
    "EHLO",
    "HELO",
    "STARTTLS",
    "AUTH",
    "MAIL FROM",
    "RCPT TO",
    "DATA",
];

pub(super) fn timeout_before_data(target: &str) -> bool {
    target
        .rsplit_once(" (")
        .and_then(|(_, step)| step.strip_suffix(')'))
        .is_some_and(|step| SMTP_STEPS_BEFORE_DATA.contains(&step))
}

/// Classify an SMTP failure. A broken connection carries no step, so every
/// I/O or protocol failure counts as "outcome unknown"; timeouts name their
/// step and are retried when they happened before the message was sent.
pub(super) fn classify_smtp(err: NetError) -> Failure {
    use legalis_net::smtp::SmtpError;
    match &err {
        NetError::Smtp(e) => match &**e {
            SmtpError::Rejected { reply, .. } if reply.is_transient() => {
                Failure::Retry(AuditError::from(err))
            }
            SmtpError::AllRecipientsRejected { results, .. }
                if !results.is_empty() && results.iter().all(|r| r.is_transient()) =>
            {
                Failure::Retry(AuditError::from(err))
            }
            _ => Failure::Stop(AuditError::from(err)),
        },
        NetError::Transport {
            kind: TransportKind::Connect,
            ..
        } => Failure::Retry(AuditError::from(err)),
        NetError::Timeout { target, .. } if timeout_before_data(target) => {
            Failure::Retry(AuditError::from(err))
        }
        NetError::Transport {
            kind: TransportKind::Io | TransportKind::Other,
            ..
        }
        | NetError::Timeout { .. }
        | NetError::Protocol { .. } => Failure::Stop(AuditError::outcome_unknown(format!(
            "SMTP submission: {err}"
        ))),
        _ => Failure::Stop(AuditError::from(err)),
    }
}

fn stop(err: NetError) -> Failure {
    Failure::Stop(AuditError::from(err))
}

fn invalid(what: impl Into<String>) -> Failure {
    Failure::Stop(AuditError::ExportError(what.into()))
}

pub(crate) fn http_client(deliverer: &ReportDeliverer) -> Result<HttpClient, Failure> {
    let mut builder = HttpClient::builder(deliverer.http_options.clone())
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(deliverer.attempt_timeout);
    if let Some(clock) = &deliverer.clock {
        builder = builder.clock(Arc::clone(clock));
    }
    builder
        .build()
        .and_then(|c| c.without_redirects())
        .map_err(stop)
}

// ---------------------------------------------------------------------------
// E-mail
// ---------------------------------------------------------------------------

struct Email<'a> {
    to: &'a [String],
    cc: &'a [String],
    subject: &'a str,
    body: &'a str,
    server: &'a str,
    port: u16,
    username: Option<&'a str>,
    password: Option<&'a str>,
}

/// Submits `message` to `server` (host, port): implicit TLS on port 465,
/// STARTTLS on every other port, never plain text.
pub(crate) async fn submit_mail(
    deliverer: &ReportDeliverer,
    server: (&str, u16),
    username: Option<&str>,
    password: Option<&str>,
    message: &legalis_net::smtp::Message,
) -> Result<legalis_net::smtp::SendReport, Failure> {
    use legalis_net::smtp::{SUBMISSIONS_PORT, SmtpClient, SmtpCredentials, TlsMode};
    let tls_mode = if server.1 == SUBMISSIONS_PORT {
        TlsMode::Implicit
    } else {
        TlsMode::StartTls
    };
    let mut client = SmtpClient::builder(server.0, server.1)
        .tls_mode(tls_mode)
        .tls_options(deliverer.smtp_tls.clone());
    match (username, password) {
        (Some(user), Some(password)) => {
            client = client.credentials(SmtpCredentials::new(user, password));
        }
        (None, Some(_)) => {
            return Err(invalid(
                "email delivery: an SMTP password without a user name",
            ));
        }
        _ => {}
    }
    if let Some(timeouts) = &deliverer.smtp_timeouts {
        client = client.timeouts(*timeouts);
    }
    let client = client.build().map_err(stop)?;
    client.send(message).await.map_err(classify_smtp)
}

async fn send_email(deliverer: &ReportDeliverer, payload: &Payload, email: &Email<'_>) -> Outcome {
    use legalis_net::smtp::{Attachment, Mailbox, Message};
    if email.to.is_empty() {
        return Err(invalid("email delivery: no recipients"));
    }
    if email.server.trim().is_empty() {
        return Err(Failure::Stop(AuditError::not_configured("SMTP server")));
    }
    let sender = deliverer
        .email_sender
        .as_deref()
        .and_then(|s| Mailbox::new(s).ok())
        .or_else(|| email.username.and_then(|u| Mailbox::new(u).ok()))
        .ok_or_else(|| {
            Failure::Stop(AuditError::not_configured(
                "email sender address (ReportDeliverer::with_email_sender, \
                 or an SMTP user name that is an address)",
            ))
        })?;
    let mut builder = Message::builder().from(sender);
    if let Some(clock) = &deliverer.clock {
        builder = builder.clock(Arc::clone(clock));
    }
    let mut builder = builder.subject(email.subject).text(email.body);
    for address in email.to {
        builder = builder.to(Mailbox::new(address.as_str()).map_err(stop)?);
    }
    for address in email.cc {
        builder = builder.cc(Mailbox::new(address.as_str()).map_err(stop)?);
    }
    let attachment = Attachment::new(
        payload.file_name.as_str(),
        payload.content_type,
        payload.content.clone(),
    )
    .map_err(stop)?;
    let message = builder.attachment(attachment).build().map_err(stop)?;

    let report = submit_mail(
        deliverer,
        (email.server, email.port),
        email.username,
        email.password,
        &message,
    )
    .await?;
    let accepted: Vec<&str> = report.accepted().iter().map(|r| r.address()).collect();
    let mut metadata = HashMap::from([
        ("recipients".to_string(), accepted.join(", ")),
        ("subject".to_string(), email.subject.to_string()),
        ("message_id".to_string(), message.message_id().to_string()),
        ("attachment".to_string(), payload.file_name.clone()),
        ("sha256".to_string(), payload.sha256_hex.clone()),
        ("server_reply".to_string(), report.reply().text()),
    ]);
    if !report.rejected().is_empty() {
        let rejected: Vec<String> = report
            .rejected()
            .iter()
            .map(|r| format!("{} ({})", r.address(), r.reply().code()))
            .collect();
        metadata.insert("rejected_recipients".to_string(), rejected.join(", "));
    }
    Ok((format!("Email to {:?}", email.to), metadata))
}

// ---------------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------------

#[cfg_attr(not(feature = "blob-s3"), allow(dead_code))]
struct S3Target<'a> {
    bucket: &'a str,
    key_prefix: &'a str,
    region: &'a str,
    endpoint: Option<&'a str>,
    access_key: &'a str,
    secret_key: &'a str,
}

/// `<prefix>/<file name>` without empty segments at the joint.
#[cfg(any(test, feature = "blob-s3"))]
pub(super) fn object_key(prefix: &str, file_name: &str) -> String {
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        file_name.to_string()
    } else {
        format!("{prefix}/{file_name}")
    }
}

#[cfg(feature = "blob-s3")]
async fn send_s3(deliverer: &ReportDeliverer, payload: &Payload, s3: &S3Target<'_>) -> Outcome {
    use legalis_net::blob::{BlobClient, BlobConfig, S3Settings};
    if s3.access_key.is_empty() || s3.secret_key.is_empty() {
        return Err(Failure::Stop(AuditError::not_configured("S3 credentials")));
    }
    if s3.bucket.is_empty() || s3.region.is_empty() {
        return Err(Failure::Stop(AuditError::not_configured(
            "S3 bucket and region",
        )));
    }
    let (endpoint, path_style) = match s3.endpoint {
        Some(e) if !e.trim().is_empty() => (e.to_string(), true),
        _ => (format!("https://s3.{}.amazonaws.com", s3.region), false),
    };
    let settings = S3Settings::new(
        &endpoint,
        s3.region,
        s3.bucket,
        s3.access_key,
        s3.secret_key,
    )
    .path_style(path_style)
    .timeout(deliverer.attempt_timeout);
    let mut builder = BlobClient::builder(BlobConfig::s3(settings))
        .http_options(deliverer.http_options.clone())
        .retry_policy(RetryPolicy::no_retries());
    if let Some(clock) = &deliverer.clock {
        builder = builder.clock(Arc::clone(clock));
    }
    let client = builder.build().map_err(stop)?;
    let key = object_key(s3.key_prefix, &payload.file_name);
    client
        .put(&key, payload.content.clone())
        .await
        .map_err(|e| classify_http(e, true, "S3 upload"))?;
    Ok((
        format!("S3: s3://{}/{key}", s3.bucket),
        HashMap::from([
            ("bucket".to_string(), s3.bucket.to_string()),
            ("key".to_string(), key),
            ("region".to_string(), s3.region.to_string()),
            ("sha256".to_string(), payload.sha256_hex.clone()),
        ]),
    ))
}

#[cfg(not(feature = "blob-s3"))]
async fn send_s3(_: &ReportDeliverer, _: &Payload, _: &S3Target<'_>) -> Outcome {
    Err(Failure::Stop(AuditError::unsupported(
        "S3 delivery (cargo feature `blob-s3` of legalis-audit)",
    )))
}

// ---------------------------------------------------------------------------
// Webhook
// ---------------------------------------------------------------------------

async fn send_webhook(
    deliverer: &ReportDeliverer,
    payload: &Payload,
    url: &str,
    method: &HttpMethod,
    headers: &HashMap<String, String>,
    authentication: Option<&WebhookAuth>,
) -> Outcome {
    let method = match method {
        HttpMethod::Post => Method::Post,
        HttpMethod::Put => Method::Put,
        HttpMethod::Patch => Method::Patch,
        HttpMethod::Get => {
            return Err(invalid(
                "webhook delivery: a GET request cannot carry the report (use POST, PUT or PATCH)",
            ));
        }
    };
    let mut idempotent = matches!(method, Method::Put);
    let mut request = Request::new(method, url)
        .map_err(stop)?
        .body(payload.content.clone(), payload.content_type)
        .map_err(stop)?;
    // Sorted, so that requests are reproducible.
    let mut names: Vec<&String> = headers.keys().collect();
    names.sort();
    for name in names {
        if let Some(value) = headers.get(name) {
            request = request.header(name, value).map_err(stop)?;
        }
    }
    request = request
        .header("Legalis-Report-Name", &header_safe(&payload.file_name))
        .map_err(stop)?
        .header("Legalis-Report-Sha256", &payload.sha256_hex)
        .map_err(stop)?;
    match authentication {
        Some(WebhookAuth::Bearer { token }) => {
            request = request.bearer_auth(token).map_err(stop)?;
        }
        Some(WebhookAuth::Basic { username, password }) => {
            let token = legalis_crypto::encoding::base64_encode(
                format!("{username}:{password}").as_bytes(),
            );
            request = request
                .header("Authorization", &format!("Basic {token}"))
                .map_err(stop)?;
        }
        Some(WebhookAuth::ApiKey { header, key }) => {
            request = request.header(header, key).map_err(stop)?;
        }
        None => {}
    }
    let mut metadata = HashMap::from([
        ("url".to_string(), legalis_net::redact::redact_url(url)),
        ("sha256".to_string(), payload.sha256_hex.clone()),
    ]);
    if let (Some(secret), Some(event_id)) = (&deliverer.webhook_secret, &payload.event_id) {
        request = request
            .header("Legalis-Event-Id", event_id)
            .map_err(stop)?
            .idempotency_key(event_id)
            .map_err(stop)?
            .signer(Arc::new(legalis_net::webhook::WebhookSigner::new(
                secret.clone(),
            )));
        idempotent = true;
        metadata.insert("event_id".to_string(), event_id.clone());
    }
    let client = http_client(deliverer)?;
    let response = client
        .send(request)
        .await
        .map_err(|e| classify_http(e, idempotent, "webhook delivery"))?;
    metadata.insert("status".to_string(), response.status().to_string());
    Ok((
        format!("Webhook: {}", legalis_net::redact::redact_url(url)),
        metadata,
    ))
}

/// Percent-encodes every byte outside printable ASCII (and `%` itself), so
/// that any file name fits in a header value.
pub(super) fn header_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'%' {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Slack and Teams
// ---------------------------------------------------------------------------

/// The report as text, when it is UTF-8 and short enough to inline.
fn inline_text(payload: &Payload, limit: usize) -> Option<&str> {
    if payload.content.len() > limit {
        return None;
    }
    let text = std::str::from_utf8(&payload.content).ok()?;
    // Control characters other than line breaks and tabs mean binary data.
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return None;
    }
    Some(text)
}

/// Slack `mrkdwn` escaping (`&`, `<`, `>`), and no early end of the code
/// block.
pub(crate) fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("```", "`\u{200b}``")
}

fn summary(payload: &Payload) -> String {
    format!(
        "Audit report {} ({} bytes, SHA-256 {})",
        payload.file_name,
        payload.content.len(),
        payload.sha256_hex
    )
}

pub(super) fn slack_payload(
    payload: &Payload,
    channel: Option<&str>,
    username: Option<&str>,
    icon_emoji: Option<&str>,
) -> (serde_json::Value, bool) {
    let inline = inline_text(payload, SLACK_INLINE_LIMIT);
    let text = match inline {
        Some(report) => format!(
            "{}\n```\n{}\n```",
            slack_escape(&summary(payload)),
            slack_escape(report)
        ),
        None => format!(
            "{}\nThe report itself is not included: it is binary or larger than {} bytes.",
            slack_escape(&summary(payload)),
            SLACK_INLINE_LIMIT
        ),
    };
    let mut body = serde_json::json!({ "text": text });
    if let Some(map) = body.as_object_mut() {
        if let Some(c) = channel {
            map.insert("channel".into(), c.into());
        }
        if let Some(u) = username {
            map.insert("username".into(), u.into());
        }
        if let Some(i) = icon_emoji {
            map.insert("icon_emoji".into(), i.into());
        }
    }
    (body, inline.is_some())
}

/// POST `body` to a webhook whose URL is itself the credential (Slack and
/// Teams): every error is rewritten so that it names the origin only.
async fn post_secret_webhook(
    deliverer: &ReportDeliverer,
    webhook_url: &str,
    body: &serde_json::Value,
    what: &str,
) -> Result<legalis_net::http::Response, Failure> {
    let attempt = async {
        let request = Request::post(webhook_url)
            .map_err(stop)?
            .json(body)
            .map_err(stop)?;
        let client = http_client(deliverer)?;
        client
            .send(request)
            .await
            .map_err(|e| classify_http(e, false, what))
    };
    attempt.await.map_err(|f| scrub_failure(f, webhook_url))
}

/// Replace the secret part of `url` (everything after the host) in the
/// messages of `failure` by `/...`.
pub(crate) fn scrub_failure(failure: Failure, url: &str) -> Failure {
    let scrub = |err: AuditError| match err {
        AuditError::ExportError(m) => AuditError::ExportError(scrub_text(&m, url)),
        AuditError::InvalidRecord(m) => AuditError::InvalidRecord(scrub_text(&m, url)),
        AuditError::StorageError(m) => AuditError::StorageError(scrub_text(&m, url)),
        AuditError::QueryError(m) => AuditError::QueryError(scrub_text(&m, url)),
        AuditError::TamperDetected(m) => AuditError::TamperDetected(scrub_text(&m, url)),
        other => {
            let text = other.to_string();
            let clean = scrub_text(&text, url);
            if clean == text {
                other
            } else {
                AuditError::ExportError(clean)
            }
        }
    };
    match failure {
        Failure::Retry(e) => Failure::Retry(scrub(e)),
        Failure::Stop(e) => Failure::Stop(scrub(e)),
    }
}

pub(crate) fn scrub_text(message: &str, url: &str) -> String {
    let origin = super::url_origin_text(url);
    let mut out = message.replace(url, &origin);
    let secret = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.find(['/', '?', '#']).map(|at| &rest[at..]))
        .unwrap_or_default();
    // Also the path alone (a parsed and re-printed URL may differ in its
    // scheme or host spelling) and each long path segment.
    if secret.len() > 1 {
        out = out.replace(secret, "/...");
        for segment in secret.split(['/', '?', '#', '&', '=']) {
            if segment.len() >= 6 {
                out = out.replace(segment, "...");
            }
        }
    }
    out
}

/// Posts `body` to a Slack incoming webhook; only the answer `ok` is a
/// success.
pub(crate) async fn post_slack(
    deliverer: &ReportDeliverer,
    webhook_url: &str,
    body: &serde_json::Value,
) -> Result<(), Failure> {
    if webhook_url.trim().is_empty() {
        return Err(Failure::Stop(AuditError::not_configured(
            "Slack webhook URL",
        )));
    }
    let response = post_secret_webhook(deliverer, webhook_url, body, "Slack message").await?;
    let answer = String::from_utf8_lossy(response.body());
    if answer.trim() != "ok" {
        return Err(invalid(format!(
            "Slack answered {:?} instead of \"ok\"",
            answer.chars().take(200).collect::<String>()
        )));
    }
    Ok(())
}

/// Posts `body` to a Teams webhook and returns the status of its success.
pub(crate) async fn post_teams(
    deliverer: &ReportDeliverer,
    webhook_url: &str,
    body: &serde_json::Value,
) -> Result<u16, Failure> {
    if webhook_url.trim().is_empty() {
        return Err(Failure::Stop(AuditError::not_configured(
            "Teams webhook URL",
        )));
    }
    let response = post_secret_webhook(deliverer, webhook_url, body, "Teams message").await?;
    let answer = String::from_utf8_lossy(response.body());
    let answer = answer.trim();
    if response.status() == 200 && !(answer.is_empty() || answer == "1") {
        return Err(invalid(format!(
            "Teams answered {:?}",
            answer.chars().take(200).collect::<String>()
        )));
    }
    Ok(response.status())
}

/// The Teams message that carries one Adaptive Card with `blocks`.
pub(crate) fn adaptive_card(blocks: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "contentUrl": null,
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": blocks
            }
        }]
    })
}

async fn send_slack(
    deliverer: &ReportDeliverer,
    payload: &Payload,
    webhook_url: &str,
    channel: Option<&str>,
    username: Option<&str>,
    icon_emoji: Option<&str>,
) -> Outcome {
    let (body, inline) = slack_payload(payload, channel, username, icon_emoji);
    post_slack(deliverer, webhook_url, &body).await?;
    Ok((
        format!("Slack: {:?}", channel),
        HashMap::from([
            (
                "webhook_url".to_string(),
                super::url_origin_text(webhook_url),
            ),
            (
                "channel".to_string(),
                channel.unwrap_or_default().to_string(),
            ),
            ("report_inline".to_string(), inline.to_string()),
            ("sha256".to_string(), payload.sha256_hex.clone()),
        ]),
    ))
}

pub(super) fn teams_payload(payload: &Payload) -> (serde_json::Value, bool) {
    let inline = inline_text(payload, TEAMS_INLINE_LIMIT);
    let mut blocks = vec![serde_json::json!({
        "type": "TextBlock",
        "text": summary(payload),
        "weight": "Bolder",
        "wrap": true
    })];
    match inline {
        Some(report) => blocks.push(serde_json::json!({
            "type": "TextBlock",
            "text": report,
            "fontType": "Monospace",
            "wrap": true
        })),
        None => blocks.push(serde_json::json!({
            "type": "TextBlock",
            "text": format!(
                "The report itself is not included: it is binary or larger than {TEAMS_INLINE_LIMIT} bytes."
            ),
            "wrap": true
        })),
    }
    let body = adaptive_card(blocks);
    (body, inline.is_some())
}

async fn send_teams(deliverer: &ReportDeliverer, payload: &Payload, webhook_url: &str) -> Outcome {
    let (body, inline) = teams_payload(payload);
    let status = post_teams(deliverer, webhook_url, &body).await?;
    Ok((
        "Microsoft Teams".to_string(),
        HashMap::from([
            (
                "webhook_url".to_string(),
                super::url_origin_text(webhook_url),
            ),
            ("status".to_string(), status.to_string()),
            ("report_inline".to_string(), inline.to_string()),
            ("sha256".to_string(), payload.sha256_hex.clone()),
        ]),
    ))
}
