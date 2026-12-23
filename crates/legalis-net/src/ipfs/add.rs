//! `add`: a streamed upload whose root CID is recomputed here.

use legalis_crypto::multiformats::Cid;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::wrappers::ReceiverStream;

use super::error::{malformed, mismatch};
use super::importer::UnixFsImporter;
use super::options::{AddOptions, kubo_hash_name};
use super::rpc::{KuboClient, multipart_frame, parse_cid};
use crate::error::{NetError, TimeoutScope};
use crate::redact::redact_url;

/// Pieces of the request body in flight.
const CHANNEL_DEPTH: usize = 4;

/// The result of `add`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AddResult {
    /// The root CID, reported by the node and equal to the one computed
    /// here.
    pub cid: Cid,
    /// The file size.
    pub file_size: u64,
    /// The DAG's cumulative size (blocks plus link overhead).
    pub cumulative_size: u64,
}

#[derive(Deserialize)]
struct AddLine {
    #[serde(rename = "Hash")]
    hash: Option<String>,
}

type Chunk = Result<Vec<u8>, std::io::Error>;

/// The root CID of a Kubo `add` answer: newline-delimited JSON objects,
/// the last one with a `Hash` naming the root.
pub(super) fn reported_root(answer: &[u8]) -> Result<Cid, NetError> {
    let mut reported = None;
    for line in answer
        .split(|b| *b == b'\n')
        .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
    {
        let parsed: AddLine =
            serde_json::from_slice(line).map_err(|e| malformed("add answer", e.to_string()))?;
        if let Some(hash) = parsed.hash {
            reported = Some(hash);
        }
    }
    let reported = reported.ok_or_else(|| malformed("add answer", "no Hash line"))?;
    parse_cid(&reported, "add answer")
}

/// A streamed `add` in progress: write the file with [`Self::write`], then
/// [`Self::finish`]. The body goes to the node as it is written (multipart,
/// chunked) while the root CID is computed locally from the same bytes.
pub struct AddUpload {
    sender: Option<mpsc::Sender<Chunk>>,
    importer: Option<UnixFsImporter>,
    task: JoinHandle<Result<Vec<u8>, NetError>>,
    suffix: Vec<u8>,
    idle: std::time::Duration,
    url: String,
}

impl std::fmt::Debug for AddUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddUpload")
            .field("url", &redact_url(&self.url))
            .finish_non_exhaustive()
    }
}

impl KuboClient {
    /// Start a streamed `add` with `options`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for inconsistent options (CIDv0 with a
    /// hash other than SHA-256), [`super::IpfsError::Unsupported`] for a hash
    /// not offered, and a failing random source.
    pub fn add_stream(&self, options: &AddOptions) -> Result<AddUpload, NetError> {
        let importer = UnixFsImporter::new(options)?;
        let boundary = self.boundary()?;
        let (prefix, suffix) = multipart_frame(&boundary);
        let query = [
            (
                "cid-version",
                if options.cid_version_value() == legalis_crypto::multiformats::CidVersion::V1 {
                    "1"
                } else {
                    "0"
                }
                .to_string(),
            ),
            ("raw-leaves", options.uses_raw_leaves().to_string()),
            ("hash", kubo_hash_name(options.hash_value()).to_string()),
            ("chunker", format!("size-{}", options.chunk_size_value())),
            ("trickle", "false".to_string()),
            ("pin", options.pins().to_string()),
            ("progress", "false".to_string()),
        ];
        let url = self.url("add", &query);
        let (sender, receiver) = mpsc::channel::<Chunk>(CHANNEL_DEPTH);
        let body = reqwest::Body::wrap_stream(ReceiverStream::new(receiver));
        let request = self
            .request(&url)?
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        let client = self.clone();
        let task_url = url.clone();
        let task = tokio::spawn(async move {
            let mut response = client
                .execute(
                    request,
                    &task_url,
                    client.read_limits().max_response_value(),
                )
                .await?;
            response.read_all().await
        });
        let mut upload = AddUpload {
            sender: Some(sender),
            importer: Some(importer),
            task,
            suffix,
            idle: self.read_limits().idle_timeout_value(),
            url,
        };
        upload.queue(prefix)?;
        Ok(upload)
    }

    /// `add` of `data` (see [`Self::add_stream`]).
    ///
    /// # Errors
    ///
    /// As for [`AddUpload::write`] and [`AddUpload::finish`].
    pub async fn add(&self, data: &[u8], options: &AddOptions) -> Result<AddResult, NetError> {
        let mut upload = self.add_stream(options)?;
        for piece in data.chunks(256 * 1024) {
            upload.write(piece).await?;
        }
        upload.finish().await
    }
}

impl AddUpload {
    fn queue(&mut self, bytes: Vec<u8>) -> Result<(), NetError> {
        // The channel is empty at the start, so the prefix always fits.
        match &self.sender {
            Some(sender) => sender
                .try_send(Ok(bytes))
                .map_err(|_| NetError::protocol("the upload channel is closed")),
            None => Err(NetError::protocol("the upload is finished")),
        }
    }

    async fn send(&mut self, bytes: Vec<u8>) -> Result<(), NetError> {
        let Some(sender) = &self.sender else {
            return Err(NetError::protocol("the upload is finished"));
        };
        match tokio::time::timeout(self.idle, sender.send(Ok(bytes))).await {
            Ok(Ok(())) => Ok(()),
            // The request ended early: its error explains why.
            Ok(Err(_)) => Err(self.failure().await),
            Err(_) => Err(NetError::Timeout {
                target: redact_url(&self.url),
                scope: TimeoutScope::Operation,
                after: self.idle,
            }),
        }
    }

    async fn failure(&mut self) -> NetError {
        self.sender = None;
        match (&mut self.task).await {
            Ok(Err(error)) => error,
            Ok(Ok(_)) => NetError::protocol("the node answered before the upload finished"),
            Err(_) => NetError::protocol("the upload task failed"),
        }
    }

    /// Send the next bytes of the file.
    ///
    /// # Errors
    ///
    /// The request's error when the node stopped reading, or
    /// [`NetError::Timeout`] when it does not accept data for the idle
    /// timeout.
    pub async fn write(&mut self, data: &[u8]) -> Result<(), NetError> {
        self.importer
            .as_mut()
            .ok_or_else(|| NetError::protocol("the upload is finished"))?
            .push(data)?;
        if data.is_empty() {
            return Ok(());
        }
        self.send(data.to_vec()).await
    }

    /// End the file, wait for the node's answer, and check its root CID
    /// against the one computed here.
    ///
    /// # Errors
    ///
    /// [`super::IpfsError::CidMismatch`] when they differ (for example
    /// because the node's import settings differ from the
    /// [`AddOptions`]), [`super::IpfsError::Malformed`] for an answer
    /// without a CID, and transport and API errors.
    pub async fn finish(mut self) -> Result<AddResult, NetError> {
        let suffix = std::mem::take(&mut self.suffix);
        self.send(suffix).await?;
        self.sender = None;
        let answer = match (&mut self.task).await {
            Ok(result) => result?,
            Err(_) => return Err(NetError::protocol("the upload task failed")),
        };
        let reported = reported_root(&answer)?;
        let imported = self
            .importer
            .take()
            .ok_or_else(|| NetError::protocol("the upload is finished"))?
            .finish()?;
        if reported != imported.root {
            return Err(mismatch(
                reported.to_string(),
                format!(
                    "the data imports to {} here; the node's import settings differ",
                    imported.root
                ),
            ));
        }
        Ok(AddResult {
            cid: reported,
            file_size: imported.file_size,
            cumulative_size: imported.cumulative_size,
        })
    }
}

impl Drop for AddUpload {
    fn drop(&mut self) {
        if self.sender.is_some() {
            // Abandoned: make the request fail instead of completing a
            // truncated file.
            if let Some(sender) = self.sender.take() {
                let _ = sender.try_send(Err(std::io::Error::other("upload abandoned")));
            }
            self.task.abort();
        }
    }
}
