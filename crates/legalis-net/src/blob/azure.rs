//! The Azure Blob Storage backend: every request is sent by this crate's
//! [`HttpClient`] and authorized with Shared Key (HMAC-SHA256 over the
//! canonical request), so each answer has a size limit, retries pause on
//! the injected clock, and conditional writes and ranged reads are signed
//! like every other header.
//!
//! Reference: "Authorize with Shared Key" in the Azure Storage REST API
//! documentation (service version 2015-02-21 and later: an empty
//! `Content-Length` for bodies of zero bytes).

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::client::ObjectInfo;
use super::common::{METADATA_LIMIT, encode, head_info, invalid, partial_content};
use super::config::AzureSettings;
use super::error::BlobError;
use super::s3_xml;
use crate::digest::hmac_sha256;
use crate::error::NetError;
use crate::http::{HttpClient, Method, Request, RequestSigner, Response, SigningRequest};

const BACKEND: &str = "azure";
/// The REST API version every request asks for.
pub(crate) const API_VERSION: &str = "2021-12-02";

/// The standard headers of the string to sign, in order, after the verb.
const STANDARD_HEADERS: [&str; 11] = [
    "content-encoding",
    "content-language",
    "content-length",
    "content-md5",
    "content-type",
    "date",
    "if-modified-since",
    "if-match",
    "if-none-match",
    "if-unmodified-since",
    "range",
];

/// Shared Key request signer: sets `x-ms-date` (from the client clock) and
/// `x-ms-version`, then `Authorization: SharedKey <account>:<signature>`.
pub(crate) struct SharedKeySigner {
    account: String,
    key: Vec<u8>,
}

impl fmt::Debug for SharedKeySigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedKeySigner")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl SharedKeySigner {
    pub(crate) fn new(account: &str, key_b64: &str) -> Result<Self, NetError> {
        let key = STANDARD.decode(key_b64.trim()).map_err(|_| {
            NetError::from(BlobError::Backend {
                backend: BACKEND,
                reason: "the account key is not valid Base64".to_string(),
            })
        })?;
        if key.is_empty() {
            return Err(NetError::not_configured("Azure storage account key"));
        }
        Ok(Self {
            account: account.to_string(),
            key,
        })
    }

    /// The string to sign of a request whose headers are final.
    pub(crate) fn string_to_sign(
        &self,
        method: Method,
        url: &str,
        headers: &[(String, String)],
        body_len: usize,
    ) -> Result<String, NetError> {
        let header = |name: &str| -> String {
            headers
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut out = String::new();
        out.push_str(method.as_str());
        out.push('\n');
        for name in STANDARD_HEADERS {
            if name == "content-length" {
                if body_len > 0 {
                    out.push_str(&body_len.to_string());
                }
            } else {
                out.push_str(&header(name));
            }
            out.push('\n');
        }
        let mut ms: Vec<(String, String)> = headers
            .iter()
            .filter(|(n, _)| n.to_ascii_lowercase().starts_with("x-ms-"))
            .map(|(n, v)| (n.to_ascii_lowercase(), unfold(v)))
            .collect();
        ms.sort();
        for (name, value) in ms {
            out.push_str(&name);
            out.push(':');
            out.push_str(&value);
            out.push('\n');
        }
        out.push_str(&canonical_resource(&self.account, url)?);
        Ok(out)
    }
}

/// Header values with runs of whitespace replaced by one space.
fn unfold(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `/<account><encoded path>` and one `\n<name>:<values>` line per query
/// parameter (names in lower case and sorted, values decoded, several
/// values sorted and comma-separated).
pub(crate) fn canonical_resource(account: &str, url: &str) -> Result<String, NetError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| NetError::InvalidUrl {
        url: crate::redact::redact_url(url),
        reason: e.to_string(),
    })?;
    let mut out = format!("/{account}{}", parsed.path());
    let mut params: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (name, value) in parsed.query_pairs() {
        params
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(value.into_owned());
    }
    for (name, mut values) in params {
        values.sort();
        out.push('\n');
        out.push_str(&name);
        out.push(':');
        out.push_str(&values.join(","));
    }
    Ok(out)
}

/// `now` as an HTTP date; a clock before 1970 or at or after the year
/// 10000 cannot be expressed (and `httpdate` would panic).
fn http_date(now: SystemTime) -> Result<String, NetError> {
    let in_range = now
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|since| since.as_secs() < 253_402_300_800);
    if !in_range {
        return Err(NetError::invalid_request(
            "the clock is outside the range of HTTP dates (1970 to 9999)",
        ));
    }
    Ok(httpdate::fmt_http_date(now))
}

impl RequestSigner for SharedKeySigner {
    fn sign(&self, request: &mut SigningRequest<'_>, now: SystemTime) -> Result<(), NetError> {
        let method = request.method();
        let url = request.url().to_string();
        let body_len = request.body().len();
        let headers = request.headers_mut();
        headers.insert("x-ms-date", &http_date(now)?)?;
        headers.insert("x-ms-version", API_VERSION)?;
        let snapshot: Vec<(String, String)> = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        let to_sign = self.string_to_sign(method, &url, &snapshot, body_len)?;
        let mac = hmac_sha256(&self.key, to_sign.as_bytes())?;
        headers.insert(
            "authorization",
            &format!("SharedKey {}:{}", self.account, STANDARD.encode(mac)),
        )
    }
}

pub(crate) struct AzureBackend {
    signer: Arc<SharedKeySigner>,
    container_url: String,
}

impl AzureBackend {
    pub(crate) fn new(settings: &AzureSettings) -> Result<Self, NetError> {
        if settings.account_name.is_empty() || settings.account_key_b64.is_empty() {
            return Err(NetError::not_configured(
                "Azure storage account credentials",
            ));
        }
        if settings.container.is_empty() {
            return Err(NetError::not_configured("Azure container"));
        }
        let endpoint = settings
            .endpoint
            .clone()
            .unwrap_or_else(|| format!("https://{}.blob.core.windows.net", settings.account_name));
        reqwest::Url::parse(&endpoint).map_err(|e| NetError::InvalidUrl {
            url: crate::redact::redact_url(&endpoint),
            reason: e.to_string(),
        })?;
        Ok(Self {
            signer: Arc::new(SharedKeySigner::new(
                &settings.account_name,
                &settings.account_key_b64,
            )?),
            container_url: format!("{endpoint}/{}", encode(&settings.container, false)),
        })
    }

    fn object_url(&self, key: &str) -> String {
        format!("{}/{}", self.container_url, encode(key, true))
    }

    fn signed(&self, request: Request) -> Request {
        request.signer(self.signer.clone())
    }

    async fn upload(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
        if_absent: bool,
    ) -> Result<(), NetError> {
        let mut request = Request::put(&self.object_url(key))?
            .header("x-ms-blob-type", "BlockBlob")?
            .body(body, "application/octet-stream")?
            .max_response_bytes(METADATA_LIMIT);
        if if_absent {
            // A retry after a lost answer would meet the blob this request
            // created and report `AlreadyExists` falsely.
            request = request.header("if-none-match", "*")?.idempotent(false);
        }
        let response = http.send_any_status(self.signed(request)).await?;
        match response.status() {
            200 | 201 => Ok(()),
            409 | 412 if if_absent => Err(BlobError::AlreadyExists {
                key: key.to_string(),
            }
            .into()),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn put(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        self.upload(http, key, body, false).await
    }

    pub(crate) async fn put_if_absent(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        self.upload(http, key, body, true).await
    }

    /// Upload `first` and the rest of `reader` as blocks of `part_size`
    /// bytes (Put Block), then commit them in order (Put Block List).
    /// Uncommitted blocks are discarded by the service.
    pub(crate) async fn put_blocks<R>(
        &self,
        http: &HttpClient,
        key: &str,
        first: Vec<u8>,
        reader: &mut R,
        part_size: usize,
    ) -> Result<u64, NetError>
    where
        R: tokio::io::AsyncRead + Unpin + Send,
    {
        let object_url = self.object_url(key);
        let mut total = 0u64;
        let mut part = first;
        let mut ids = Vec::new();
        loop {
            // Block ids of one blob must have equal length.
            let id = STANDARD.encode(format!("block-{:06}", ids.len()));
            total += part.len() as u64;
            let request = Request::put(&format!(
                "{object_url}?comp=block&blockid={}",
                encode(&id, false)
            ))?
            .body(std::mem::take(&mut part), "application/octet-stream")?
            .max_response_bytes(METADATA_LIMIT);
            let response = http.send_any_status(self.signed(request)).await?;
            if response.status() != 201 {
                return Err(failure(response, key));
            }
            ids.push(id);
            part = super::client::read_chunk(reader, part_size).await?;
            if part.is_empty() {
                break;
            }
            if ids.len() >= 50_000 {
                return Err(BlobError::Backend {
                    backend: BACKEND,
                    reason: "more than 50 000 blocks".to_string(),
                }
                .into());
            }
        }
        let mut document = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>");
        for id in &ids {
            document.push_str(&format!("<Latest>{id}</Latest>"));
        }
        document.push_str("</BlockList>");
        let request = Request::put(&format!("{object_url}?comp=blocklist"))?
            .body(document.into_bytes(), "application/xml")?
            .max_response_bytes(METADATA_LIMIT);
        let response = http.send_any_status(self.signed(request)).await?;
        if response.status() != 201 {
            return Err(failure(response, key));
        }
        Ok(total)
    }

    pub(crate) async fn get(
        &self,
        http: &HttpClient,
        key: &str,
        limit: u64,
    ) -> Result<Vec<u8>, NetError> {
        let request = self.signed(Request::get(&self.object_url(key))?.max_response_bytes(limit));
        let response = http.send_any_status(request).await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        Ok(response.into_body())
    }

    /// Bytes `start..=end` of the object and the object's total size.
    pub(crate) async fn get_range(
        &self,
        http: &HttpClient,
        key: &str,
        start: u64,
        end: u64,
    ) -> Result<(Vec<u8>, u64), NetError> {
        let request = self.signed(
            Request::get(&self.object_url(key))?
                .header("range", &format!("bytes={start}-{end}"))?
                .max_response_bytes(end - start + 1),
        );
        let response = http.send_any_status(request).await?;
        match response.status() {
            206 => partial_content(response, start),
            // An empty blob has no satisfiable range.
            416 if start == 0 => Ok((Vec::new(), 0)),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn head(&self, http: &HttpClient, key: &str) -> Result<ObjectInfo, NetError> {
        let request = self.signed(
            Request::new(Method::Head, &self.object_url(key))?.max_response_bytes(METADATA_LIMIT),
        );
        let response = http.send_any_status(request).await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        head_info(&response, key)
    }

    pub(crate) async fn delete(&self, http: &HttpClient, key: &str) -> Result<(), NetError> {
        let request =
            self.signed(Request::delete(&self.object_url(key))?.max_response_bytes(METADATA_LIMIT));
        let response = http.send_any_status(request).await?;
        match response.status() {
            200 | 202 | 204 => Ok(()),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn list(
        &self,
        http: &HttpClient,
        prefix: &str,
    ) -> Result<Vec<String>, NetError> {
        let mut keys = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let mut url = format!("{}?restype=container&comp=list", self.container_url);
            if !prefix.is_empty() {
                url.push_str(&format!("&prefix={}", encode(prefix, false)));
            }
            if let Some(marker) = &marker {
                url.push_str(&format!("&marker={}", encode(marker, false)));
            }
            let response = http
                .send_any_status(
                    self.signed(Request::get(&url)?.max_response_bytes(METADATA_LIMIT)),
                )
                .await?;
            if response.status() != 200 {
                return Err(failure(response, prefix));
            }
            let page = parse_list(&response.text()?)?;
            keys.extend(page.0);
            match page.1 {
                Some(next) if Some(&next) == marker.as_ref() => {
                    return Err(invalid("the listing repeats its marker"));
                }
                Some(next) => marker = Some(next),
                None => return Ok(keys),
            }
        }
    }
}

/// The blob names and the next marker of an `EnumerationResults`
/// document. A `<Blob>` without exactly one `<Name>` is an error, not a
/// skipped entry; an empty or absent `<NextMarker>` ends the listing.
pub(crate) fn parse_list(xml: &str) -> Result<(Vec<String>, Option<String>), NetError> {
    // The root element carries attributes, so look for its tags directly.
    if !(xml.contains("<EnumerationResults") && xml.contains("</EnumerationResults>")) {
        return Err(invalid("not an EnumerationResults document"));
    }
    let blobs_section = match s3_xml::elements(xml, "Blobs").as_slice() {
        [section] => *section,
        [] if xml.contains("<Blobs />") || xml.contains("<Blobs/>") => "",
        _ => return Err(invalid("EnumerationResults without one Blobs element")),
    };
    let names = s3_xml::elements(blobs_section, "Blob")
        .into_iter()
        .map(|blob| match s3_xml::elements(blob, "Name").as_slice() {
            [name] => s3_xml::unescape(name).ok_or_else(|| invalid("bad entity in Name")),
            _ => Err(invalid("a Blob element without one Name")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let next = match s3_xml::elements(xml, "NextMarker").as_slice() {
        [] => None,
        [marker] if marker.trim().is_empty() => None,
        [marker] => Some(s3_xml::unescape(marker).ok_or_else(|| invalid("bad entity in marker"))?),
        _ => return Err(invalid("more than one NextMarker")),
    };
    Ok((names, next))
}

fn failure(response: Response, key: &str) -> NetError {
    super::common::failure(BACKEND, response, key, s3_xml::error_code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Headers;
    use std::time::{Duration, UNIX_EPOCH};

    fn signer() -> SharedKeySigner {
        match SharedKeySigner::new("myaccount", &STANDARD.encode(b"0123456789abcdef")) {
            Ok(signer) => signer,
            Err(e) => panic!("signer: {e}"),
        }
    }

    #[test]
    fn string_to_sign_follows_the_documented_layout() -> Result<(), NetError> {
        let headers = vec![
            ("x-ms-version".to_string(), API_VERSION.to_string()),
            (
                "x-ms-date".to_string(),
                "Fri, 26 Jun 2015 23:39:12 GMT".to_string(),
            ),
            ("x-ms-blob-type".to_string(), "BlockBlob".to_string()),
            ("content-type".to_string(), "text/plain".to_string()),
            ("if-none-match".to_string(), "*".to_string()),
        ];
        let text = signer().string_to_sign(
            Method::Put,
            "https://myaccount.blob.core.windows.net/mycontainer/a%20b/c.txt?comp=block&blockid=QQ%3D%3D",
            &headers,
            11,
        )?;
        assert_eq!(
            text,
            "PUT\n\n\n11\n\ntext/plain\n\n\n\n*\n\n\n\
             x-ms-blob-type:BlockBlob\n\
             x-ms-date:Fri, 26 Jun 2015 23:39:12 GMT\n\
             x-ms-version:2021-12-02\n\
             /myaccount/mycontainer/a%20b/c.txt\nblockid:QQ==\ncomp:block"
        );
        // An empty body has an empty Content-Length line.
        let text = signer().string_to_sign(
            Method::Get,
            "https://myaccount.blob.core.windows.net/c?restype=container&comp=list&prefix=",
            &[("range".to_string(), "bytes=0-9".to_string())],
            0,
        )?;
        assert_eq!(
            text,
            "GET\n\n\n\n\n\n\n\n\n\n\nbytes=0-9\n/myaccount/c\ncomp:list\nprefix:\nrestype:container"
        );
        Ok(())
    }

    #[test]
    fn signing_sets_date_version_and_authorization() -> Result<(), NetError> {
        let mut headers = Headers::new();
        let mut request = SigningRequest::new(
            Method::Get,
            "https://myaccount.blob.core.windows.net/c/k",
            &mut headers,
            b"",
            1,
        );
        signer().sign(
            &mut request,
            UNIX_EPOCH + Duration::from_secs(1_435_361_952),
        )?;
        assert_eq!(
            headers.get("x-ms-date"),
            Some("Fri, 26 Jun 2015 23:39:12 GMT")
        );
        assert_eq!(headers.get("x-ms-version"), Some(API_VERSION));
        let auth = headers.get("authorization").unwrap_or_default();
        let expected_text = "GET\n\n\n\n\n\n\n\n\n\n\n\n\
             x-ms-date:Fri, 26 Jun 2015 23:39:12 GMT\nx-ms-version:2021-12-02\n/myaccount/c/k";
        let mac = hmac_sha256(b"0123456789abcdef", expected_text.as_bytes())?;
        assert_eq!(
            auth,
            format!("SharedKey myaccount:{}", STANDARD.encode(mac))
        );
        assert!(!format!("{:?}", signer()).contains("0123456789abcdef"));
        Ok(())
    }

    /// A clock before 1970 or after the year 9999 (an HTTP date cannot
    /// express either) is a typed error from the signer, not a panic in
    /// the date formatter.
    #[test]
    fn regression_a_clock_outside_http_dates_is_a_typed_error() {
        for now in [
            UNIX_EPOCH - Duration::from_secs(1),
            UNIX_EPOCH + Duration::from_secs(253_402_300_800),
        ] {
            let mut headers = Headers::new();
            let mut request = SigningRequest::new(
                Method::Get,
                "https://myaccount.blob.core.windows.net/c/k",
                &mut headers,
                b"",
                1,
            );
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                signer().sign(&mut request, now)
            }));
            assert!(
                matches!(outcome, Ok(Err(NetError::InvalidRequest { .. }))),
                "{now:?}"
            );
        }
    }

    #[test]
    fn listings_are_parsed_strictly() -> Result<(), NetError> {
        let page = parse_list(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><EnumerationResults ServiceEndpoint=\"x\" \
             ContainerName=\"c\"><Prefix>a</Prefix><Blobs><Blob><Name>a&amp;1</Name>\
             <Properties><Content-Length>3</Content-Length></Properties></Blob>\
             <Blob><Name>a2</Name></Blob></Blobs><NextMarker>m1</NextMarker></EnumerationResults>",
        )?;
        assert_eq!(page, (vec!["a&1".into(), "a2".into()], Some("m1".into())));
        let last = parse_list(
            "<EnumerationResults ContainerName=\"c\"><Blobs /><NextMarker /></EnumerationResults>",
        )?;
        assert_eq!(last, (Vec::new(), None));
        assert!(parse_list("garbage").is_err());
        assert!(
            parse_list(
                "<EnumerationResults a=\"b\"><Blobs><Blob><Size>1</Size></Blob></Blobs>\
                 </EnumerationResults>"
            )
            .is_err()
        );
        Ok(())
    }
}
