//! The tower [`Layer`] / [`Service`] pair that applies response compression.

use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::{Request, Response};
use futures::future::BoxFuture;
use tower::{Layer, Service};

use super::config::CompressionConfig;
use super::policy::{RequestInfo, compress_response};

/// Tower layer that compresses response bodies with gzip or deflate
/// according to the request's `Accept-Encoding` header.
///
/// See the [module documentation](super) for exactly which responses are
/// compressed, which are left alone, and how streaming bodies are handled.
#[derive(Debug, Clone)]
pub struct ResponseCompressionLayer {
    config: Arc<CompressionConfig>,
}

impl ResponseCompressionLayer {
    /// A layer using `config`.
    pub fn new(config: CompressionConfig) -> Self {
        Self {
            config: Arc::new(config),
        }
    }

    /// The settings this layer applies.
    pub fn config(&self) -> &CompressionConfig {
        &self.config
    }
}

impl Default for ResponseCompressionLayer {
    fn default() -> Self {
        Self::new(CompressionConfig::default())
    }
}

impl<S> Layer<S> for ResponseCompressionLayer {
    type Service = ResponseCompression<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ResponseCompression {
            inner,
            config: Arc::clone(&self.config),
        }
    }
}

/// The service produced by [`ResponseCompressionLayer`].
#[derive(Debug, Clone)]
pub struct ResponseCompression<S> {
    inner: S,
    config: Arc<CompressionConfig>,
}

impl<S, ReqBody> Service<Request<ReqBody>> for ResponseCompression<S>
where
    S: Service<Request<ReqBody>, Response = Response<Body>>,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = S::Error;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        // Everything the decision needs from the request is captured before
        // the request is handed to the inner service.
        let info = RequestInfo::from_request(&req);
        let config = Arc::clone(&self.config);
        let future = self.inner.call(req);
        Box::pin(async move {
            let response = future.await?;
            Ok(compress_response(&config, &info, response))
        })
    }
}
