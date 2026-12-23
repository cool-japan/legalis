//! The task that owns a NATS connection: it writes what the handles ask
//! for, dispatches messages, answers `PING`, sends keep-alive `PING`s,
//! and reconnects and resubscribes after a failure.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use super::client::{Cmd, Shared, lock};
use super::connection::{NatsConnection, READ_CHUNK, closed, protocol_error};
use super::error::NatsError;
use super::message::Message;
use super::proto::{ServerOp, encode_sub, encode_unsub, parse_op};
use super::subscription::Item;
use crate::error::{NetError, TransportKind};
use crate::stream::transport;

/// Commands held while reconnecting, beyond which new ones fail.
const MAX_HELD: usize = 100_000;

/// Who waits for a `PONG`.
enum PongWaiter {
    KeepAlive,
    Flush {
        done: oneshot::Sender<Result<(), NetError>>,
        errors_before: u64,
    },
}

/// Why serving a connection stopped.
enum Stop {
    /// Closed on request, or every handle is gone.
    Closed(Option<oneshot::Sender<()>>),
    /// The connection failed.
    Lost(NetError),
}

async fn write(
    conn: &mut NatsConnection,
    bytes: &[u8],
    limit: Duration,
    target: &str,
) -> Result<(), NetError> {
    let result = tokio::time::timeout(limit, async {
        conn.stream.write_all(bytes).await?;
        conn.stream.flush().await
    })
    .await;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(transport(target, TransportKind::Io, e)),
        Err(_) => Err(transport(
            target,
            TransportKind::Io,
            std::io::Error::new(std::io::ErrorKind::TimedOut, "write stalled"),
        )),
    }
}

fn dispatch(shared: &Shared, sid: u64, message: Message) {
    shared.messages_in.fetch_add(1, Ordering::SeqCst);
    if sid != 0 && sid == shared.mux_sid.load(Ordering::SeqCst) {
        let token = message
            .subject()
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_string();
        if let Some(waiter) = lock(&shared.requests).remove(&token) {
            let _ = waiter.send(message);
        }
        return;
    }
    let subs = lock(&shared.subs);
    if let Some(entry) = subs.get(&sid) {
        match entry.sender.try_send(Item::Message(message)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                entry.dropped.fetch_add(1, Ordering::SeqCst);
                shared.dropped.fetch_add(1, Ordering::SeqCst);
            }
            // The subscription is being dropped; its UNSUB is queued.
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

/// Send `SUB` for every registered subscription not yet sent on this
/// connection.
async fn resubscribe(
    shared: &Shared,
    conn: &mut NatsConnection,
    epoch: u64,
) -> Result<(), NetError> {
    let pending: Vec<(u64, Vec<u8>)> = lock(&shared.subs)
        .iter()
        .filter(|(_, e)| e.epoch != epoch)
        .map(|(sid, e)| (*sid, encode_sub(&e.subject, e.queue.as_deref(), *sid)))
        .collect();
    let limit = shared.settings.timeouts.handshake_timeout();
    for (sid, bytes) in pending {
        write(conn, &bytes, limit, &shared.settings.target).await?;
        if let Some(entry) = lock(&shared.subs).get_mut(&sid) {
            entry.epoch = epoch;
        }
    }
    Ok(())
}

/// Carry out one command; `Err` when the connection failed.
async fn command(
    shared: &Shared,
    conn: &mut NatsConnection,
    epoch: u64,
    cmd: Cmd,
    pongs: &mut VecDeque<PongWaiter>,
) -> Result<Option<Stop>, NetError> {
    let target = &shared.settings.target;
    let limit = shared.settings.timeouts.handshake_timeout();
    match cmd {
        Cmd::Write { bytes, done } => {
            if done.is_closed() {
                // The caller gave up (its deadline passed): do not send a
                // message it was told failed.
                return Ok(None);
            }
            match write(conn, &bytes, limit, target).await {
                Ok(()) => {
                    let _ = done.send(Ok(()));
                }
                Err(e) => {
                    let _ = done.send(Err(NatsError::disconnected("publish").into()));
                    return Err(e);
                }
            }
        }
        Cmd::Subscribe { sid, done } => {
            let bytes = lock(&shared.subs).get(&sid).and_then(|e| {
                (e.epoch != epoch).then(|| encode_sub(&e.subject, e.queue.as_deref(), sid))
            });
            if let Some(bytes) = bytes {
                if let Err(e) = write(conn, &bytes, limit, target).await {
                    let _ = done.send(Err(NatsError::disconnected("subscribe").into()));
                    return Err(e);
                }
                if let Some(entry) = lock(&shared.subs).get_mut(&sid) {
                    entry.epoch = epoch;
                }
            }
            let _ = done.send(Ok(()));
        }
        Cmd::Unsubscribe { sid } => {
            write(conn, &encode_unsub(sid, None), limit, target).await?;
        }
        Cmd::Flush { done } => {
            // Errors not reported by an earlier flush, including those
            // that arrived before this one began.
            let errors_before = lock(&shared.errors).flushed;
            if let Err(e) = write(conn, b"PING\r\n", limit, target).await {
                let _ = done.send(Err(NatsError::disconnected("flush").into()));
                return Err(e);
            }
            pongs.push_back(PongWaiter::Flush {
                done,
                errors_before,
            });
        }
        Cmd::Close { done } => return Ok(Some(Stop::Closed(Some(done)))),
    }
    Ok(None)
}

/// Handle every complete operation in the read buffer.
async fn operations(
    shared: &Shared,
    conn: &mut NatsConnection,
    pongs: &mut VecDeque<PongWaiter>,
    outstanding: &mut u32,
) -> Result<(), NetError> {
    let target = &shared.settings.target;
    let limit = shared.settings.timeouts.handshake_timeout();
    let max = {
        let info = lock(&shared.info);
        usize::try_from(info.max_payload)
            .unwrap_or(usize::MAX)
            .saturating_add(64 * 1024)
            .min(shared.settings.max_inbound_message)
    };
    loop {
        let (op, used) = match parse_op(conn.buf.chunk(), max) {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(()),
            Err(reason) => return Err(protocol_error(target, &reason)),
        };
        conn.buf.consume(used);
        match op {
            ServerOp::Msg { sid, message } => dispatch(shared, sid, message),
            ServerOp::Ping => write(conn, b"PONG\r\n", limit, target).await?,
            ServerOp::Pong => {
                *outstanding = 0;
                if let Some(PongWaiter::Flush {
                    done,
                    errors_before,
                }) = pongs.pop_front()
                {
                    let result = match lock(&shared.errors).complete_flush(errors_before) {
                        Some(error) => Err(error.into()),
                        None => Ok(()),
                    };
                    let _ = done.send(result);
                }
            }
            ServerOp::Info(info) => {
                if info.ldm {
                    tracing::info!(server = %target, "NATS server entered lame-duck mode");
                }
                *lock(&shared.info) = *info;
            }
            ServerOp::Ok => {}
            ServerOp::Err(message) => {
                let error = NatsError::from_server(&message);
                tracing::warn!(server = %target, error = %error, "NATS server error");
                let keeps = error.keeps_connection();
                lock(&shared.errors).push(error.clone());
                if !keeps {
                    return Err(error.into());
                }
            }
        }
    }
}

/// Serve `conn` until it fails or the client closes.
async fn serve(
    shared: &Shared,
    conn: &mut NatsConnection,
    commands: &mut mpsc::UnboundedReceiver<Cmd>,
    held: &mut VecDeque<Cmd>,
    epoch: u64,
) -> Stop {
    let target = shared.settings.target.clone();
    let mut pongs: VecDeque<PongWaiter> = VecDeque::new();
    let mut outstanding: u32 = 0;
    let result: Result<Stop, NetError> = async {
        resubscribe(shared, conn, epoch).await?;
        while let Some(cmd) = held.pop_front() {
            if let Some(stop) = command(shared, conn, epoch, cmd, &mut pongs).await? {
                return Ok(stop);
            }
        }
        let mut ticker = tokio::time::interval(shared.settings.ping_interval);
        ticker.tick().await;
        let mut chunk = vec![0_u8; READ_CHUNK];
        loop {
            tokio::select! {
                read = conn.stream.read(&mut chunk) => {
                    let n = read.map_err(|e| transport(&target, TransportKind::Io, e))?;
                    if n == 0 {
                        return Err(closed(&target));
                    }
                    conn.buf.extend(&chunk[..n]);
                    operations(shared, conn, &mut pongs, &mut outstanding).await?;
                }
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else {
                        return Ok(Stop::Closed(None));
                    };
                    if let Some(stop) = command(shared, conn, epoch, cmd, &mut pongs).await? {
                        return Ok(stop);
                    }
                }
                _ = ticker.tick() => {
                    if outstanding >= shared.settings.max_pings_outstanding {
                        return Err(transport(
                            &target,
                            TransportKind::Io,
                            std::io::Error::new(std::io::ErrorKind::TimedOut, "stale connection: PING unanswered"),
                        ));
                    }
                    write(conn, b"PING\r\n", shared.settings.timeouts.handshake_timeout(), &target).await?;
                    pongs.push_back(PongWaiter::KeepAlive);
                    outstanding += 1;
                }
            }
        }
    }
    .await;
    for waiter in pongs {
        if let PongWaiter::Flush { done, .. } = waiter {
            let _ = done.send(Err(NatsError::disconnected("flush").into()));
        }
    }
    match result {
        Ok(stop) => stop,
        Err(e) => Stop::Lost(e),
    }
}

/// Reconnect under the policy; `None` when it gave up or the client
/// closed meanwhile.
async fn reconnect(
    shared: &Shared,
    commands: &mut mpsc::UnboundedReceiver<Cmd>,
    held: &mut VecDeque<Cmd>,
) -> Result<NatsConnection, Option<oneshot::Sender<()>>> {
    let policy = &shared.settings.reconnect;
    let mut attempt: u32 = 1;
    loop {
        if attempt > policy.max_attempts_value() {
            tracing::warn!(server = %shared.settings.target, "NATS reconnection gave up");
            return Err(None);
        }
        let pause = policy.backoff_delay(attempt, shared.settings.random.as_ref());
        let sleep = shared.settings.clock.sleep(pause);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => break,
                cmd = commands.recv() => match cmd {
                    None => return Err(None),
                    Some(Cmd::Close { done }) => return Err(Some(done)),
                    Some(Cmd::Flush { done }) => {
                        let _ = done.send(Err(NatsError::disconnected("flush").into()));
                    }
                    Some(other) if held.len() < MAX_HELD => held.push_back(other),
                    Some(Cmd::Write { done, .. } | Cmd::Subscribe { done, .. }) => {
                        let _ = done.send(Err(NatsError::disconnected("reconnection").into()));
                    }
                    Some(Cmd::Unsubscribe { .. }) => {}
                },
            }
        }
        match NatsConnection::open(&shared.settings).await {
            Ok(conn) => return Ok(conn),
            Err(e) => {
                tracing::debug!(server = %shared.settings.target, attempt, error = %e, "NATS reconnect failed");
                attempt += 1;
            }
        }
    }
}

/// The driver task.
pub(crate) async fn run(
    shared: Arc<Shared>,
    mut conn: NatsConnection,
    mut commands: mpsc::UnboundedReceiver<Cmd>,
) {
    let mut held: VecDeque<Cmd> = VecDeque::new();
    let mut epoch: u64 = 1;
    let closer = loop {
        match serve(&shared, &mut conn, &mut commands, &mut held, epoch).await {
            Stop::Closed(done) => {
                let _ = conn.stream.shutdown().await;
                break done;
            }
            Stop::Lost(error) => {
                tracing::debug!(server = %shared.settings.target, error = %error, "NATS connection lost");
                // Replies to pending requests went to the old connection.
                lock(&shared.requests).clear();
                match reconnect(&shared, &mut commands, &mut held).await {
                    Ok(new) => {
                        conn = new;
                        epoch += 1;
                        *lock(&shared.info) = conn.info.clone();
                        shared.reconnects.fetch_add(1, Ordering::SeqCst);
                        for entry in lock(&shared.subs).values() {
                            let _ = entry.sender.try_send(Item::Reconnected);
                        }
                    }
                    Err(done) => break done,
                }
            }
        }
    };
    shared.closed.store(true, Ordering::SeqCst);
    lock(&shared.subs).clear();
    lock(&shared.requests).clear();
    commands.close();
    let fail = |cmd: Cmd| match cmd {
        Cmd::Write { done, .. } | Cmd::Subscribe { done, .. } | Cmd::Flush { done } => {
            let _ = done.send(Err(NatsError::Closed.into()));
        }
        Cmd::Close { done } => {
            let _ = done.send(());
        }
        Cmd::Unsubscribe { .. } => {}
    };
    held.into_iter().for_each(fail);
    while let Ok(cmd) = commands.try_recv() {
        fail(cmd);
    }
    if let Some(done) = closer {
        let _ = done.send(());
    }
}
