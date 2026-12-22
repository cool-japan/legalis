//! Server-side SigV4 verification for the AWS mocks.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::super::http_server::{MockResponse, RecordedRequest};
use crate::http::{Headers, Method};
use crate::sigv4::{Credentials, SigV4Signer};

/// The largest accepted clock difference, as AWS allows.
const MAX_SKEW: Duration = Duration::from_secs(300);

pub(crate) struct Identity {
    pub(crate) access_key: String,
    pub(crate) secret: String,
    pub(crate) session_token: Option<String>,
    pub(crate) region: String,
    pub(crate) service: &'static str,
}

pub(crate) fn json_error(status: u16, code: &str, message: &str) -> MockResponse {
    MockResponse::json(
        status,
        &serde_json::json!({ "__type": code, "message": message }),
    )
    .header("content-type", "application/x-amz-json-1.1")
}

/// `YYYYMMDDTHHMMSSZ` to a time.
fn parse_amz_date(stamp: &str) -> Option<SystemTime> {
    let bytes = stamp.as_bytes();
    if bytes.len() != 16 || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> { stamp.get(range)?.parse().ok() };
    let (y, m, d) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + number(9..11)? * 3600 + number(11..13)? * 60 + number(13..15)?;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// Recomputes the SigV4 signature of `request`.
pub(crate) fn verify(identity: &Identity, request: &RecordedRequest) -> Result<(), MockResponse> {
    let denied = |message: &str| json_error(400, "InvalidSignatureException", message);
    let authorization = request
        .header("authorization")
        .ok_or_else(|| json_error(400, "MissingAuthenticationTokenException", "no signature"))?;
    let rest = authorization
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or_else(|| denied("unsupported algorithm"))?;
    let mut credential = None;
    let mut signed_headers = None;
    let mut signature = None;
    for part in rest.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("Credential=") {
            credential = Some(v);
        } else if let Some(v) = part.strip_prefix("SignedHeaders=") {
            signed_headers = Some(v);
        } else if let Some(v) = part.strip_prefix("Signature=") {
            signature = Some(v);
        }
    }
    let (Some(credential), Some(signed_headers), Some(signature)) =
        (credential, signed_headers, signature)
    else {
        return Err(denied("malformed Authorization header"));
    };
    let scope: Vec<&str> = credential.split('/').collect();
    if scope.first() != Some(&identity.access_key.as_str()) {
        return Err(json_error(
            400,
            "UnrecognizedClientException",
            "The security token included in the request is invalid.",
        ));
    }
    if scope.get(2) != Some(&identity.region.as_str()) || scope.get(3) != Some(&identity.service) {
        return Err(denied("wrong credential scope"));
    }
    if let Some(token) = &identity.session_token
        && request.header("x-amz-security-token") != Some(token.as_str())
    {
        return Err(json_error(
            400,
            "UnrecognizedClientException",
            "The security token included in the request is invalid.",
        ));
    }
    let stamp = request
        .header("x-amz-date")
        .ok_or_else(|| denied("x-amz-date missing"))?;
    let time = parse_amz_date(stamp).ok_or_else(|| denied("bad x-amz-date"))?;
    let skew = match SystemTime::now().duration_since(time) {
        Ok(behind) => behind,
        Err(ahead) => ahead.duration(),
    };
    if skew > MAX_SKEW {
        return Err(denied("Signature expired"));
    }
    if !signed_headers.split(';').any(|h| h == "x-amz-target") {
        return Err(denied("x-amz-target must be signed"));
    }
    let mut headers = Headers::new();
    for name in signed_headers.split(';') {
        let value = request
            .header(name)
            .ok_or_else(|| denied("a signed header is missing"))?;
        headers
            .insert(name, value)
            .map_err(|_| denied("bad signed header"))?;
    }
    let host = request.header("host").ok_or_else(|| denied("no host"))?;
    let url = format!("http://{host}{}", request.path());
    let mut credentials = Credentials::new(&identity.access_key, &identity.secret);
    if let Some(token) = &identity.session_token {
        credentials = credentials.with_session_token(token);
    }
    let signer = SigV4Signer::new(credentials, &identity.region, identity.service)
        .map_err(|_| denied("signer"))?;
    let details = signer
        .sign_headers(Method::Post, &url, &mut headers, request.body(), time)
        .map_err(|_| denied("cannot recompute the signature"))?;
    let same = details.signed_headers() == signed_headers
        && details.signature().len() == signature.len()
        && details
            .signature()
            .bytes()
            .zip(signature.bytes())
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if same {
        Ok(())
    } else {
        Err(denied(
            "The request signature we calculated does not match the signature you provided.",
        ))
    }
}
