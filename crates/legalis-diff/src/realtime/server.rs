//! Sending updates over HTTPS: server-sent events and WebSocket.

use super::{Delivery, DiffUpdate, Event, ServerSentEvents, UpdateType};
use crate::service_error::{ServiceError, ServiceResult};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{self, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::stream::{self, Stream, StreamExt};
use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256};
use legalis_crypto::rand::random_array;
use legalis_net::tls::{TlsListener, TlsServerOptions, TlsServerStream};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Sleep};

/// The largest message a WebSocket client may send. The server has no use for
/// any.
const MAX_CLIENT_MESSAGE: usize = 4096;

/// Decides who may follow a statute. It is asked once for each request.
pub trait EventAccess: Send + Sync {
    /// Whether whoever sent this bearer token (`Authorization: Bearer ...`),
    /// or none, may get the updates of the statute.
    fn allows(&self, statute_id: &str, bearer_token: Option<&str>) -> bool;
}

impl<F: Fn(&str, Option<&str>) -> bool + Send + Sync> EventAccess for F {
    fn allows(&self, statute_id: &str, bearer_token: Option<&str>) -> bool {
        self(statute_id, bearer_token)
    }
}

/// One token that opens every statute.
///
/// It keeps no copy of the token, only a keyed hash of it, and compares in
/// constant time.
pub struct BearerToken {
    key: [u8; 32],
    tag: Vec<u8>,
}

impl BearerToken {
    /// Accepts this token.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a token of less than 16 characters,
    /// [`ServiceError::Internal`] without random numbers.
    pub fn new(token: &str) -> ServiceResult<Self> {
        if token.len() < 16 {
            return Err(ServiceError::invalid(
                "a bearer token must have at least 16 characters",
            ));
        }
        let internal = |err: legalis_crypto::CryptoError| ServiceError::Internal(err.to_string());
        let key = random_array().map_err(internal)?;
        let tag = hmac_sha256(&key, token.as_bytes()).map_err(internal)?;
        Ok(Self {
            key,
            tag: tag.as_ref().to_vec(),
        })
    }
}

impl std::fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BearerToken").finish_non_exhaustive()
    }
}

impl EventAccess for BearerToken {
    fn allows(&self, _statute_id: &str, bearer_token: Option<&str>) -> bool {
        bearer_token
            .is_some_and(|token| verify_hmac_sha256(&self.key, token.as_bytes(), &self.tag).is_ok())
    }
}

/// The limits of an [`EventServer`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EventServerOptions {
    /// Most connections at a time (default 256). Further ones wait.
    pub max_connections: usize,
    /// How often a quiet connection gets a sign of life (default 15 seconds).
    /// A connection to which nothing could be sent for three times as long is
    /// closed; this also ends a connection without a valid request.
    pub keep_alive: Duration,
}

impl Default for EventServerOptions {
    fn default() -> Self {
        Self {
            max_connections: 256,
            keep_alive: Duration::from_secs(15),
        }
    }
}

/// An HTTPS server that sends the updates of [`ServerSentEvents`].
///
/// - `GET /statutes/{id}/events` answers with server-sent events. The type of
///   an event is `incremental`, `conflict`, `conflict-resolved`,
///   `session-ended` or `initial`, its data the [`DiffUpdate`] as JSON. A
///   client that reconnects with `Last-Event-ID` gets what it missed.
/// - `GET /statutes/{id}/ws` opens a WebSocket. Each message is a JSON object
///   `{"id": ..., "update": ...}`. A client goes on after an update with
///   `?after=<id>`.
///
/// When updates could not be kept for a client, it gets an event `missed` (over
/// WebSocket `{"missed": n}`) and has to read the statute anew; after a
/// reconnection the number is not known and `null`.
///
/// Every request needs the consent of an [`EventAccess`]. Browsers cannot set
/// the `Authorization` header on an `EventSource` or a `WebSocket`: read the
/// events there with `fetch`. With
/// [`TlsServerOptions::require_client_certificates_pem`], only clients with a
/// certificate get as far as that.
///
/// The server runs on the Tokio runtime it was started on, until it is dropped
/// or [`Self::shutdown`].
#[derive(Debug)]
pub struct EventServer {
    address: SocketAddr,
    stop: watch::Sender<bool>,
    task: JoinHandle<io::Result<()>>,
}

#[derive(Clone)]
struct Shared {
    events: ServerSentEvents,
    access: Arc<dyn EventAccess>,
    keep_alive: Duration,
    stop: watch::Receiver<bool>,
}

impl EventServer {
    /// Listens on this address; port 0 takes a free one.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unavailable`] when the address is not free, otherwise as
    /// [`TlsListener::new`].
    pub async fn bind(
        address: SocketAddr,
        tls: &TlsServerOptions,
        events: ServerSentEvents,
        access: impl EventAccess + 'static,
        options: EventServerOptions,
    ) -> ServiceResult<Self> {
        let tcp = TcpListener::bind(address).await.map_err(unavailable)?;
        let address = tcp.local_addr().map_err(unavailable)?;
        let (stop, stopped) = watch::channel(false);
        let listener = Guard {
            tls: TlsListener::new(tcp, tls, &[b"http/1.1"])?,
            free: Arc::new(Semaphore::new(options.max_connections.max(1))),
            patience: options.keep_alive * 3,
        };
        let routes = Router::new()
            .route("/statutes/{id}/events", get(server_sent_events))
            .route("/statutes/{id}/ws", get(web_socket))
            .with_state(Shared {
                events,
                access: Arc::new(access),
                keep_alive: options.keep_alive,
                stop: stopped.clone(),
            });
        let serving = axum::serve(listener, routes).with_graceful_shutdown(until(stopped));
        Ok(Self {
            address,
            stop,
            task: tokio::spawn(serving.into_future()),
        })
    }

    /// The address it listens on.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Ends all connections and waits for that.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Internal`] when the server ended with a panic,
    /// [`ServiceError::Unavailable`] when it ended with an error.
    pub async fn shutdown(self) -> ServiceResult<()> {
        self.stop.send_replace(true);
        match self.task.await {
            Ok(ended) => ended.map_err(unavailable),
            Err(err) => Err(ServiceError::Internal(format!("the event server: {err}"))),
        }
    }
}

fn unavailable(err: io::Error) -> ServiceError {
    ServiceError::Unavailable(format!("the event server: {err}"))
}

/// Waits until the server is shut down or dropped.
async fn until(mut stopped: watch::Receiver<bool>) {
    // An error means that the sender, and so the server, was dropped.
    let _ = stopped.wait_for(|stopped| *stopped).await;
}

/// A subscription that ends with the connection.
struct Subscription {
    events: ServerSentEvents,
    statute_id: String,
    id: String,
    /// Whether to tell the client first that updates are lost.
    incomplete: bool,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.events.unsubscribe(&self.statute_id, &self.id);
    }
}

impl Shared {
    fn subscribe(
        &self,
        statute_id: String,
        headers: &HeaderMap,
        after: Option<&str>,
    ) -> Result<Subscription, Response> {
        if !self.access.allows(&statute_id, bearer_token(headers)) {
            let challenge = [(header::WWW_AUTHENTICATE, "Bearer")];
            return Err((StatusCode::UNAUTHORIZED, challenge).into_response());
        }
        let (id, incomplete) = match after {
            None => (self.events.subscribe(&statute_id), false),
            Some(after) => {
                let resumed = self.events.subscribe_after(&statute_id, after);
                (resumed.subscriber_id, !resumed.complete)
            }
        };
        Ok(Subscription {
            events: self.events.clone(),
            statute_id,
            id,
            incomplete,
        })
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim_start())
}

/// What a client gets.
#[derive(Serialize)]
#[serde(untagged)]
enum Sent<'a> {
    Update { id: &'a str, update: &'a DiffUpdate },
    Missed { missed: Option<u64> },
}

impl Subscription {
    fn opening(&self) -> Option<Sent<'static>> {
        self.incomplete.then_some(Sent::Missed { missed: None })
    }
}

/// The messages for a delivery, one for each update.
fn messages(delivery: &Delivery) -> impl Iterator<Item = Sent<'_>> {
    let updates = delivery
        .updates
        .iter()
        .map(|Event { id, update }| Sent::Update {
            id,
            update: update.as_ref(),
        });
    let missed = (delivery.missed > 0).then_some(Sent::Missed {
        missed: Some(delivery.missed),
    });
    updates.chain(missed)
}

async fn server_sent_events(
    State(shared): State<Shared>,
    Path(statute_id): Path<String>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<sse::Event, Infallible>>>, Response> {
    let after = headers
        .get("last-event-id")
        .map(|id| id.to_str().unwrap_or(""));
    let subscription = shared.subscribe(statute_id, &headers, after)?;
    let opening: Vec<_> = subscription
        .opening()
        .iter()
        .filter_map(sse_event)
        .collect();
    let deliveries = stream::unfold(subscription, |subscription| async {
        let delivery = subscription.events.next(&subscription.id).await.ok()?;
        let events: Vec<_> = messages(&delivery).filter_map(|m| sse_event(&m)).collect();
        Some((stream::iter(events), subscription))
    });
    let all = stream::iter(opening)
        .chain(deliveries.flatten())
        .take_until(Box::pin(until(shared.stop)))
        .map(Ok);
    Ok(Sse::new(all).keep_alive(KeepAlive::new().interval(shared.keep_alive)))
}

/// `None` only if an update could not be written as JSON, which has no cause.
fn sse_event(sent: &Sent<'_>) -> Option<sse::Event> {
    match sent {
        Sent::Update { id, update } => {
            let name = match update.update_type {
                UpdateType::Initial => "initial",
                UpdateType::Incremental => "incremental",
                UpdateType::Conflict => "conflict",
                UpdateType::ConflictResolved => "conflict-resolved",
                UpdateType::SessionEnded => "session-ended",
            };
            sse::Event::default().id(*id).event(name).json_data(update)
        }
        Sent::Missed { .. } => sse::Event::default().event("missed").json_data(sent),
    }
    .ok()
}

#[derive(Deserialize)]
struct After {
    after: Option<String>,
}

async fn web_socket(
    State(shared): State<Shared>,
    Path(statute_id): Path<String>,
    Query(After { after }): Query<After>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Response> {
    let subscription = shared.subscribe(statute_id, &headers, after.as_deref())?;
    Ok(upgrade
        .max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            // An error is the end of the connection, and nobody is left to
            // hear of it.
            let _ = follow(socket, &subscription, &shared).await;
        }))
}

async fn follow(
    mut socket: WebSocket,
    subscription: &Subscription,
    shared: &Shared,
) -> Result<(), axum::Error> {
    let text = |sent: &Sent<'_>| {
        serde_json::to_string(sent)
            .map(|json| Message::Text(json.into()))
            .map_err(axum::Error::new)
    };
    if let Some(opening) = subscription.opening() {
        socket.send(text(&opening)?).await?;
    }
    let mut stopped = std::pin::pin!(until(shared.stop.clone()));
    let mut signs_of_life = tokio::time::interval(shared.keep_alive);
    loop {
        tokio::select! {
            () = &mut stopped => return socket.send(Message::Close(None)).await,
            _ = signs_of_life.tick() => socket.send(Message::Ping("".into())).await?,
            received = socket.recv() => match received {
                None => return Ok(()),
                // Pings are answered by the socket itself. So is the closing,
                // but the answer is only queued: without the flush the
                // connection can be dropped before it has left.
                Some(received) => {
                    if matches!(received?, Message::Close(_)) {
                        return futures::SinkExt::flush(&mut socket).await;
                    }
                }
            },
            delivery = subscription.events.next(&subscription.id) => {
                let Ok(delivery) = delivery else {
                    return socket.send(Message::Close(None)).await;
                };
                for sent in messages(&delivery) {
                    socket.send(text(&sent)?).await?;
                }
            }
        }
    }
}

/// Listens with TLS, and gives each connection its limits.
struct Guard {
    tls: TlsListener,
    free: Arc<Semaphore>,
    patience: Duration,
}

impl axum::serve::Listener for Guard {
    type Io = Guarded;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Guarded, SocketAddr) {
        // Never closed, so there is always a permit in the end.
        let permit = Arc::clone(&self.free).acquire_owned().await.ok();
        let stream = self.tls.accept().await;
        let peer = stream.peer_addr();
        let guarded = Guarded {
            stream,
            deadline: Box::pin(tokio::time::sleep(self.patience)),
            patience: self.patience,
            _permit: permit,
        };
        (guarded, peer)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tls.local_addr()
    }
}

/// A connection that ends when nothing could be written to it for some time.
struct Guarded {
    stream: TlsServerStream,
    deadline: Pin<Box<Sleep>>,
    patience: Duration,
    _permit: Option<OwnedSemaphorePermit>,
}

impl Guarded {
    fn overdue(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        match self.deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Err(io::ErrorKind::TimedOut.into()),
            Poll::Pending => Ok(()),
        }
    }

    fn wrote(&mut self, written: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        if matches!(written, Poll::Ready(Ok(1..))) {
            let deadline = Instant::now() + self.patience;
            self.deadline.as_mut().reset(deadline);
        }
        written
    }
}

impl AsyncRead for Guarded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.overdue(cx)?;
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Guarded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.overdue(cx)?;
        let written = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.wrote(written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.overdue(cx)?;
        let written = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.wrote(written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.overdue(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.overdue(cx)?;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
