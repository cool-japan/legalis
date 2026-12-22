//! A mock-server connection that reads requests and writes frames queued
//! by other connections (pub/sub deliveries, broker fan-out) on one thread:
//! the socket is read in short slices, and queued frames are written
//! between slices.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use super::io::Conn;

/// Read slice: the longest a queued frame waits before it is written.
const SLICE: Duration = Duration::from_millis(5);
/// Most bytes buffered from the client before the connection is dropped.
const MAX_INPUT: usize = 64 * 1024 * 1024;

/// What one [`Duplex::pump`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pump {
    /// Bytes arrived (they are in [`Duplex::input`]).
    Data,
    /// Nothing arrived within the slice.
    Idle,
    /// The client closed the connection, it failed, it was idle too long,
    /// or the server is shutting down.
    Closed,
}

/// A connection with an input buffer and an outbound queue.
pub(crate) struct Duplex {
    conn: Conn,
    input: Vec<u8>,
    outbox: Receiver<Vec<u8>>,
    idle_limit: Duration,
    last_activity: Instant,
}

impl Duplex {
    /// Wrap `conn` (any TLS handshake already completed), writing what
    /// arrives on `outbox`. The connection is closed after `idle_limit`
    /// without traffic in either direction.
    pub(crate) fn new(
        conn: Conn,
        outbox: Receiver<Vec<u8>>,
        idle_limit: Duration,
    ) -> io::Result<Self> {
        conn.tcp().set_read_timeout(Some(SLICE))?;
        Ok(Self {
            conn,
            input: Vec::new(),
            outbox,
            idle_limit,
            last_activity: Instant::now(),
        })
    }

    /// Bytes received and not yet consumed.
    pub(crate) fn input(&self) -> &[u8] {
        &self.input
    }

    /// Drop the first `n` input bytes.
    pub(crate) fn consume(&mut self, n: usize) {
        self.input.drain(..n.min(self.input.len()));
    }

    /// Write and flush `bytes` now.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.last_activity = Instant::now();
        self.conn.write_all(bytes)?;
        self.conn.flush()
    }

    /// Write every queued frame, then wait one slice for input.
    pub(crate) fn pump(&mut self, shutdown: &AtomicBool) -> Pump {
        if shutdown.load(Ordering::SeqCst) {
            return Pump::Closed;
        }
        while let Ok(frame) = self.outbox.try_recv() {
            if self.write(&frame).is_err() {
                return Pump::Closed;
            }
        }
        let mut chunk = [0_u8; 16 * 1024];
        match self.conn.read(&mut chunk) {
            Ok(0) => Pump::Closed,
            Ok(n) => {
                if self.input.len() + n > MAX_INPUT {
                    return Pump::Closed;
                }
                self.input.extend_from_slice(&chunk[..n]);
                self.last_activity = Instant::now();
                Pump::Data
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                if self.last_activity.elapsed() > self.idle_limit {
                    Pump::Closed
                } else {
                    Pump::Idle
                }
            }
            Err(_) => Pump::Closed,
        }
    }

    /// Give the connection back (to close or reset it).
    pub(crate) fn into_conn(self) -> Conn {
        self.conn
    }
}
