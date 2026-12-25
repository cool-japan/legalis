//! The tonic service of [`GrpcStatuteService`] (feature `grpc`).

use std::future::Future;

use std::pin::Pin;
use std::task::{Context, Poll};

use legalis_net::tls::{TlsListener, TlsServerOptions, TlsServerStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tonic::transport::server::{Connected, TcpConnectInfo};
use tonic::{Request, Response, Status};

use super::GrpcStatuteService;
use crate::StatuteEntry;
use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;

/// The messages, the server and the client generated from
/// `proto/registry.proto` (package `legalis.registry.v1`).
#[allow(missing_docs, clippy::all, clippy::pedantic)]
pub mod proto {
    tonic::include_proto!("legalis.registry.v1");
}

use proto::registry_service_server::{RegistryService, RegistryServiceServer};

/// Largest gRPC message accepted or sent (4 MiB).
pub const MAX_GRPC_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Page size of `ListStatutes` when the request gives 0.
pub const DEFAULT_GRPC_PAGE_SIZE: u32 = 50;
/// Largest page of `ListStatutes`.
pub const MAX_GRPC_PAGE_SIZE: u32 = 1000;

fn status(err: &ServiceError) -> Status {
    match err {
        ServiceError::InvalidInput(m) => Status::invalid_argument(m.clone()),
        ServiceError::NotConfigured { .. } => Status::permission_denied(err.to_string()),
        ServiceError::Refused(m) => Status::unauthenticated(m.clone()),
        _ => Status::internal(err.to_string()),
    }
}

fn to_json(entry: &StatuteEntry) -> Result<String, Status> {
    serde_json::to_string(entry).map_err(|e| Status::internal(format!("encoding a statute: {e}")))
}

impl GrpcStatuteService {
    /// The tonic service, with message limits of
    /// [`MAX_GRPC_MESSAGE_BYTES`].
    #[must_use]
    pub fn into_server(self) -> RegistryServiceServer<GrpcStatuteService> {
        RegistryServiceServer::new(self)
            .max_decoding_message_size(MAX_GRPC_MESSAGE_BYTES)
            .max_encoding_message_size(MAX_GRPC_MESSAGE_BYTES)
    }

    /// Serves gRPC over TLS (HTTP/2, ALPN `h2`) on `listener` until
    /// `shutdown` resolves. `tls` names this server's certificate and key
    /// and, if wanted, the CAs of the client certificates to demand. A
    /// connection that does not complete a handshake is closed; there is no
    /// clear-text fallback.
    ///
    /// # Errors
    ///
    /// A network error when the TLS options are not usable;
    /// [`ServiceError::Internal`] when the server fails.
    pub async fn serve_tls(
        self,
        listener: tokio::net::TcpListener,
        tls: &TlsServerOptions,
        shutdown: impl Future<Output = ()> + Send,
    ) -> ServiceResult<()> {
        let listener = TlsListener::new(listener, tls, &[b"h2"])?;
        let incoming = futures::stream::unfold(listener, |mut listener| async move {
            let stream = listener.accept().await;
            Some((Ok::<_, std::io::Error>(TlsIo(stream)), listener))
        });
        tonic::transport::Server::builder()
            .add_service(self.into_server())
            .serve_with_incoming_shutdown(incoming, shutdown)
            .await
            .map_err(|e| ServiceError::Internal(format!("gRPC server: {e}")))
    }

    /// Serves gRPC (HTTP/2 without TLS) on `listener` until `shutdown`
    /// resolves.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Internal`] when the server fails.
    pub async fn serve(
        self,
        listener: tokio::net::TcpListener,
        shutdown: impl Future<Output = ()> + Send,
    ) -> ServiceResult<()> {
        let incoming = tonic::transport::server::TcpIncoming::from(listener);
        tonic::transport::Server::builder()
            .add_service(self.into_server())
            .serve_with_incoming_shutdown(incoming, shutdown)
            .await
            .map_err(|e| ServiceError::Internal(format!("gRPC server: {e}")))
    }
}

/// A TLS connection as tonic wants it.
struct TlsIo(TlsServerStream);

impl Connected for TlsIo {
    type ConnectInfo = TcpConnectInfo;

    fn connect_info(&self) -> Self::ConnectInfo {
        TcpConnectInfo {
            local_addr: None,
            remote_addr: Some(self.0.peer_addr()),
        }
    }
}

impl AsyncRead for TlsIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for TlsIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[tonic::async_trait]
impl RegistryService for GrpcStatuteService {
    async fn get_statute(
        &self,
        request: Request<proto::GetStatuteRequest>,
    ) -> Result<Response<proto::GetStatuteResponse>, Status> {
        let id = request.into_inner().statute_id;
        let entry = lock(&self.registry).get(&id);
        Ok(Response::new(match entry {
            Some(entry) => proto::GetStatuteResponse {
                found: true,
                statute_json: to_json(&entry)?,
            },
            None => proto::GetStatuteResponse {
                found: false,
                statute_json: String::new(),
            },
        }))
    }

    async fn list_statutes(
        &self,
        request: Request<proto::ListStatutesRequest>,
    ) -> Result<Response<proto::ListStatutesResponse>, Status> {
        let request = request.into_inner();
        let page_size = match request.page_size {
            0 => DEFAULT_GRPC_PAGE_SIZE,
            n => n.min(MAX_GRPC_PAGE_SIZE),
        };
        let page = self.list_statutes(super::ListStatutesRequest {
            page: request.page,
            page_size,
            jurisdiction: request.jurisdiction,
            tags: request.tags,
        });
        Ok(Response::new(proto::ListStatutesResponse {
            statutes_json: page
                .statutes
                .iter()
                .map(to_json)
                .collect::<Result<_, _>>()?,
            total_count: page.total_count as u64,
            has_more: page.has_more,
        }))
    }

    async fn register_statute(
        &self,
        request: Request<proto::RegisterStatuteRequest>,
    ) -> Result<Response<proto::RegisterStatuteResponse>, Status> {
        let authorization = request
            .metadata()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        self.authorize_write(authorization.as_deref())
            .map_err(|e| status(&e))?;
        let entry: StatuteEntry = serde_json::from_str(&request.into_inner().statute_json)
            .map_err(|e| Status::invalid_argument(format!("statute_json: {e}")))?;
        let registered = lock(&self.registry).register(entry);
        match registered {
            Ok(id) => Ok(Response::new(proto::RegisterStatuteResponse {
                statute_id: id.to_string(),
            })),
            Err(e) => Err(Status::failed_precondition(e.to_string())),
        }
    }
}
