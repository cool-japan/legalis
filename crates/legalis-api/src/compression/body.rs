//! Frame-by-frame body encoding.
//!
//! [`EncodingStream`] turns the inner body's data frames into compressed
//! frames: each input frame is written to an [`oxiarc_http::Encoder`] and
//! flushed (a DEFLATE sync flush), and whatever that produced is yielded as
//! one output frame. At end of input the encoder is finished and its tail
//! (final block, checksum, gzip trailer) is yielded last.

use std::io::{self, Write};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::body::{BodyDataStream, Bytes};
use futures::Stream;
use oxiarc_http::{ContentCoding, EncodeOptions, Encoder};

/// The encoder's output buffer, shared so it can be drained after every
/// flush (the codec encoders own their writer and do not hand it back until
/// `finish`).
#[derive(Debug, Clone, Default)]
pub(crate) struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    /// Remove and return everything written so far.
    fn take(&self) -> io::Result<Bytes> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| io::Error::other("compression buffer lock poisoned"))?;
        Ok(Bytes::from(std::mem::take(&mut *guard)))
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| io::Error::other("compression buffer lock poisoned"))?;
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A stream of compressed frames read from an inner body.
pub(crate) struct EncodingStream {
    inner: BodyDataStream,
    /// `None` once the encoder has been finished (or failed).
    encoder: Option<Encoder<SharedBuffer>>,
    output: SharedBuffer,
}

impl EncodingStream {
    /// Start encoding `inner` with `coding` at `level`.
    pub(crate) fn new(
        inner: BodyDataStream,
        coding: &ContentCoding,
        level: u8,
    ) -> Result<Self, oxiarc_http::HttpCodingError> {
        let output = SharedBuffer::default();
        let encoder = Encoder::new(
            output.clone(),
            coding,
            EncodeOptions::new().with_level(level),
        )?;
        Ok(Self {
            inner,
            encoder: Some(encoder),
            output,
        })
    }

    /// Feed one input frame and return what the encoder produced for it.
    fn encode_frame(&mut self, frame: &[u8]) -> io::Result<Bytes> {
        let Some(encoder) = self.encoder.as_mut() else {
            return Err(io::Error::other("compression stream already finished"));
        };
        encoder.write_all(frame)?;
        encoder.flush()?;
        self.output.take()
    }

    /// Finish the encoder and return the tail of the compressed stream.
    fn finish(&mut self) -> io::Result<Bytes> {
        match self.encoder.take() {
            Some(encoder) => {
                encoder.finish()?;
                self.output.take()
            }
            None => Ok(Bytes::new()),
        }
    }
}

impl Stream for EncodingStream {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if this.encoder.is_none() {
                return Poll::Ready(None);
            }
            match Pin::new(&mut this.inner).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(frame))) => {
                    if frame.is_empty() {
                        continue;
                    }
                    match this.encode_frame(&frame) {
                        // The sync flush always emits bytes for non-empty
                        // input; an empty result is skipped, not sent.
                        Ok(out) if out.is_empty() => continue,
                        Ok(out) => return Poll::Ready(Some(Ok(out))),
                        Err(e) => {
                            this.encoder = None;
                            return Poll::Ready(Some(Err(axum::Error::new(e))));
                        }
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    // The inner body failed; the compressed stream cannot be
                    // completed, so it ends with the same error.
                    this.encoder = None;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    return match this.finish() {
                        Ok(tail) if tail.is_empty() => Poll::Ready(None),
                        Ok(tail) => Poll::Ready(Some(Ok(tail))),
                        Err(e) => Poll::Ready(Some(Err(axum::Error::new(e)))),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use futures::StreamExt;

    async fn encode_all(chunks: Vec<&'static [u8]>, coding: ContentCoding) -> Vec<Vec<u8>> {
        let source = futures::stream::iter(
            chunks
                .into_iter()
                .map(|c| Ok::<_, std::io::Error>(Bytes::from_static(c))),
        );
        let body = Body::from_stream(source);
        let stream = match EncodingStream::new(body.into_data_stream(), &coding, 6) {
            Ok(s) => s,
            Err(e) => panic!("encoder: {e}"),
        };
        stream
            .map(|r| match r {
                Ok(b) => b.to_vec(),
                Err(e) => panic!("frame: {e}"),
            })
            .collect()
            .await
    }

    #[tokio::test]
    async fn one_output_frame_per_input_frame_plus_tail() {
        let frames = encode_all(
            vec![b"hello ", b"", b"streaming ", b"world"],
            ContentCoding::Gzip,
        )
        .await;
        // three non-empty inputs, then the trailer
        assert_eq!(frames.len(), 4);
        let joined: Vec<u8> = frames.concat();
        assert_eq!(
            oxiarc_deflate::gzip_decompress(&joined).ok(),
            Some(b"hello streaming world".to_vec())
        );
    }

    #[tokio::test]
    async fn empty_body_still_yields_a_valid_stream() {
        let frames = encode_all(vec![], ContentCoding::Deflate).await;
        let joined: Vec<u8> = frames.concat();
        assert_eq!(oxiarc_deflate::zlib_decompress(&joined).ok(), Some(vec![]));
    }

    #[tokio::test]
    async fn inner_error_ends_the_stream_with_that_error() {
        let source = futures::stream::iter(vec![
            Ok(Bytes::from_static(b"partial")),
            Err(std::io::Error::other("boom")),
            Ok(Bytes::from_static(b"never")),
        ]);
        let body = Body::from_stream(source);
        let stream = EncodingStream::new(body.into_data_stream(), &ContentCoding::Gzip, 6);
        let Ok(stream) = stream else {
            panic!("encoder could not be built");
        };
        let items: Vec<Result<Bytes, axum::Error>> = stream.collect().await;
        assert_eq!(items.len(), 2);
        assert!(items[0].is_ok());
        assert!(items[1].is_err());
    }

    #[test]
    fn unsupported_coding_is_a_typed_error() {
        let body = Body::empty();
        let result = EncodingStream::new(
            body.into_data_stream(),
            &ContentCoding::parse("x-custom"),
            6,
        );
        assert!(result.is_err());
    }
}
