//! The S3 backend: every request (object operations, listings and
//! multipart uploads) is sent by this crate's [`HttpClient`] and signed
//! with [`crate::sigv4`], so each answer has a size limit, retries pause
//! on the injected clock, and nothing is guessed: a `HEAD` without
//! `Content-Length` or a truncated listing without a continuation token is
//! an error.

use std::sync::Arc;

use super::client::ObjectInfo;
use super::common::{METADATA_LIMIT, encode, head_info, invalid, partial_content};
use super::config::S3Settings;
use super::error::BlobError;
use super::s3_xml;
use crate::error::NetError;
use crate::http::{HttpClient, Request, Response};
use crate::sigv4::{Credentials, SigV4Signer};

const BACKEND: &str = "s3";

pub(crate) struct S3Backend {
    signer: Arc<SigV4Signer>,
    bucket_url: String,
    list_url: String,
}

impl S3Backend {
    pub(crate) fn new(settings: &S3Settings) -> Result<Self, NetError> {
        if settings.endpoint.is_empty() {
            return Err(NetError::not_configured("S3 endpoint"));
        }
        if settings.region.is_empty() {
            return Err(NetError::not_configured("S3 region"));
        }
        if settings.bucket.is_empty() {
            return Err(NetError::not_configured("S3 bucket"));
        }
        let mut credentials =
            Credentials::new(&settings.access_key_id, &settings.secret_access_key);
        if let Some(token) = &settings.session_token {
            credentials = credentials.with_session_token(token);
        }
        let signer = Arc::new(SigV4Signer::s3(credentials, &settings.region)?);
        let parsed = reqwest::Url::parse(&settings.endpoint).map_err(|e| NetError::InvalidUrl {
            url: crate::redact::redact_url(&settings.endpoint),
            reason: e.to_string(),
        })?;
        let bucket_url = if settings.path_style {
            format!("{}/{}", settings.endpoint, encode(&settings.bucket, false))
        } else {
            let host = parsed.host_str().ok_or_else(|| NetError::InvalidUrl {
                url: crate::redact::redact_url(&settings.endpoint),
                reason: "no host".to_string(),
            })?;
            let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}://{}.{host}{port}", parsed.scheme(), settings.bucket)
        };
        let list_url = if settings.path_style {
            format!("{bucket_url}?list-type=2")
        } else {
            format!("{bucket_url}/?list-type=2")
        };
        Ok(Self {
            signer,
            bucket_url,
            list_url,
        })
    }

    fn object_url(&self, key: &str) -> String {
        format!("{}/{}", self.bucket_url, encode(key, true))
    }

    fn signed(&self, request: Request) -> Request {
        request.signer(self.signer.clone())
    }

    pub(crate) async fn put(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        let request = self.signed(
            Request::put(&self.object_url(key))?
                .body(body, "application/octet-stream")?
                .max_response_bytes(METADATA_LIMIT),
        );
        let response = http.send_any_status(request).await?;
        match response.status() {
            200 | 204 => Ok(()),
            _ => Err(failure(response, key)),
        }
    }

    /// Delete `key`. S3 answers `204` whether or not the key existed.
    pub(crate) async fn delete(&self, http: &HttpClient, key: &str) -> Result<(), NetError> {
        let request =
            self.signed(Request::delete(&self.object_url(key))?.max_response_bytes(METADATA_LIMIT));
        let response = http.send_any_status(request).await?;
        match response.status() {
            200 | 202 | 204 => Ok(()),
            _ => Err(failure(response, key)),
        }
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
            // An empty object has no satisfiable range.
            416 if start == 0 => Ok((Vec::new(), 0)),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn head(&self, http: &HttpClient, key: &str) -> Result<ObjectInfo, NetError> {
        let request = self.signed(
            Request::new(crate::http::Method::Head, &self.object_url(key))?
                .max_response_bytes(METADATA_LIMIT),
        );
        let response = http.send_any_status(request).await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        head_info(&response, key)
    }

    pub(crate) async fn put_if_absent(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        let request = self.signed(
            Request::put(&self.object_url(key))?
                .header("if-none-match", "*")?
                .body(body, "application/octet-stream")?
                // A retry after a lost answer would meet the object this
                // request created and report `AlreadyExists` falsely.
                .idempotent(false)
                .max_response_bytes(METADATA_LIMIT),
        );
        let response = http.send_any_status(request).await?;
        match response.status() {
            200 | 204 => Ok(()),
            412 => Err(BlobError::AlreadyExists {
                key: key.to_string(),
            }
            .into()),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn list(
        &self,
        http: &HttpClient,
        prefix: &str,
    ) -> Result<Vec<String>, NetError> {
        let mut keys = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut url = self.list_url.clone();
            if !prefix.is_empty() {
                url.push_str(&format!("&prefix={}", encode(prefix, false)));
            }
            if let Some(token) = &token {
                url.push_str(&format!("&continuation-token={}", encode(token, false)));
            }
            let response = http
                .send_any_status(
                    self.signed(Request::get(&url)?.max_response_bytes(METADATA_LIMIT)),
                )
                .await?;
            if response.status() != 200 {
                return Err(failure(response, prefix));
            }
            let page = s3_xml::parse_list(&response.text()?)
                .map_err(|reason| NetError::from(BlobError::InvalidResponse { reason }))?;
            keys.extend(page.keys);
            match page.next_token {
                Some(next) if Some(&next) == token.as_ref() => {
                    return Err(BlobError::InvalidResponse {
                        reason: "the listing repeats its continuation token".to_string(),
                    }
                    .into());
                }
                Some(next) => token = Some(next),
                None => return Ok(keys),
            }
        }
    }

    /// Upload `first` and the rest of `reader` as a multipart upload with
    /// parts of `part_size` bytes; aborted on any error.
    pub(crate) async fn multipart<R>(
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
        let initiate = self.signed(
            Request::post(&format!("{object_url}?uploads"))?.max_response_bytes(METADATA_LIMIT),
        );
        let response = http.send_any_status(initiate).await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        let text = response.text()?;
        let upload_id = match s3_xml::elements(&text, "UploadId").as_slice() {
            [id] if !id.is_empty() => {
                s3_xml::unescape(id).ok_or_else(|| invalid("bad entity in UploadId"))?
            }
            _ => {
                return Err(invalid(
                    "InitiateMultipartUploadResult without one UploadId",
                ));
            }
        };
        let upload_query = format!("uploadId={}", encode(&upload_id, false));
        let mut total = 0u64;
        let mut part = first;
        let mut number = 1u32;
        let mut etags: Vec<(u32, String)> = Vec::new();
        let outcome: Result<(), NetError> = async {
            loop {
                total += part.len() as u64;
                let request = self.signed(
                    Request::put(&format!("{object_url}?partNumber={number}&{upload_query}"))?
                        .body(std::mem::take(&mut part), "application/octet-stream")?
                        .max_response_bytes(METADATA_LIMIT),
                );
                let response = http.send_any_status(request).await?;
                if response.status() != 200 {
                    return Err(failure(response, key));
                }
                let etag = response
                    .header("etag")
                    .ok_or_else(|| invalid("an uploaded part has no ETag"))?;
                etags.push((number, etag.to_string()));
                part = super::client::read_chunk(reader, part_size).await?;
                if part.is_empty() {
                    break;
                }
                number += 1;
                if number > 10_000 {
                    return Err(BlobError::Backend {
                        backend: BACKEND,
                        reason: "more than 10 000 parts".to_string(),
                    }
                    .into());
                }
            }
            let mut document = String::from("<CompleteMultipartUpload>");
            for (number, etag) in &etags {
                document.push_str(&format!(
                    "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag></Part>",
                    xml_escape(etag)
                ));
            }
            document.push_str("</CompleteMultipartUpload>");
            let complete = self.signed(
                Request::post(&format!("{object_url}?{upload_query}"))?
                    .body(document.into_bytes(), "application/xml")?
                    .max_response_bytes(METADATA_LIMIT),
            );
            let response = http.send_any_status(complete).await?;
            if response.status() != 200 {
                return Err(failure(response, key));
            }
            // S3 can report a failed completion inside a 200 answer.
            let text = response.text()?;
            if let Some(code) = s3_xml::error_code(&text) {
                return Err(BlobError::Backend {
                    backend: BACKEND,
                    reason: format!("multipart completion failed: {code}"),
                }
                .into());
            }
            if s3_xml::elements(&text, "CompleteMultipartUploadResult").len() != 1 {
                return Err(invalid("not a CompleteMultipartUploadResult document"));
            }
            Ok(())
        }
        .await;
        match outcome {
            Ok(()) => Ok(total),
            Err(error) => {
                // Best effort: the upload is useless; report the original
                // failure whatever the abort does.
                if let Ok(abort) = Request::delete(&format!("{object_url}?{upload_query}")) {
                    let abort = self.signed(abort.max_response_bytes(METADATA_LIMIT));
                    if let Err(abort_error) = http.send_any_status(abort).await {
                        tracing::debug!(error = %abort_error, "aborting a multipart upload failed");
                    }
                }
                Err(error)
            }
        }
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The error of a non-success answer to a request this module sent.
fn failure(response: Response, key: &str) -> NetError {
    super::common::failure(BACKEND, response, key, s3_xml::error_code)
}
