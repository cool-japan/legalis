//! A scripted hostile peer for the stateful clients: a TCP listener on
//! `127.0.0.1:0` that plays one script per accepted connection. A step
//! may first wait for bytes from the client, then sends bytes, sends and
//! closes, closes, or says nothing until the test ends. Every wait has a
//! deadline, the listener thread stops when the value is dropped, and the
//! accepted connections and the bytes received on each are recorded so a
//! test can prove that a connection in an unknown state was not reused.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long the peer lives at most.
const LIFETIME: Duration = Duration::from_secs(30);
/// How long one step waits for the client's bytes.
const READ_WAIT: Duration = Duration::from_secs(5);

/// What the peer does at one step.
#[derive(Debug, Clone)]
pub enum Act {
    /// Send the bytes and continue.
    Send(Vec<u8>),
    /// Send the bytes, then close the connection.
    SendThenClose(Vec<u8>),
    /// Close the connection.
    Close,
    /// Say nothing (keep the connection open) until the peer is dropped.
    Silent,
}

/// One step: optionally wait for a chunk from the client, then act.
#[derive(Debug, Clone)]
pub struct Step {
    /// Wait until the client has sent at least one byte (one read) first.
    pub read_first: bool,
    /// What to do then.
    pub act: Act,
}

impl Step {
    /// Wait for the client, then act.
    pub fn after_read(act: Act) -> Self {
        Self {
            read_first: true,
            act,
        }
    }

    /// Act at once (the server speaks first).
    pub fn now(act: Act) -> Self {
        Self {
            read_first: false,
            act,
        }
    }
}

/// The listener and its records.
pub struct HostilePeer {
    /// Where it listens.
    pub addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl HostilePeer {
    /// Start a peer whose `n`-th connection plays `scripts[n]` (the last
    /// script for every later connection).
    pub fn start(scripts: Vec<Vec<Step>>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let accepted = Arc::new(AtomicUsize::new(0));
        let received = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let accepted = Arc::clone(&accepted);
            let received = Arc::clone(&received);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let started = Instant::now();
                let mut workers = Vec::new();
                while !stop.load(Ordering::SeqCst) && started.elapsed() < LIFETIME {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let index = accepted.fetch_add(1, Ordering::SeqCst);
                            let script = scripts
                                .get(index)
                                .or_else(|| scripts.last())
                                .cloned()
                                .unwrap_or_default();
                            lock(&received).push(Vec::new());
                            let received = Arc::clone(&received);
                            let stop = Arc::clone(&stop);
                            workers.push(std::thread::spawn(move || {
                                play(stream, &script, index, &received, &stop, started);
                            }));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
                stop.store(true, Ordering::SeqCst);
                for worker in workers {
                    let _ = worker.join();
                }
            })
        };
        Ok(Self {
            addr,
            accepted,
            received,
            stop,
            thread: Some(thread),
        })
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `host:port`.
    pub fn host_port(&self) -> String {
        self.addr.to_string()
    }

    /// How many connections were accepted so far.
    pub fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// The bytes received on each connection so far.
    pub fn received(&self) -> Vec<Vec<u8>> {
        lock(&self.received).clone()
    }
}

impl Drop for HostilePeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn record(received: &Mutex<Vec<Vec<u8>>>, index: usize, bytes: &[u8]) {
    if let Some(slot) = lock(received).get_mut(index) {
        slot.extend_from_slice(bytes);
    }
}

/// Read one chunk (or nothing before the deadline / the stop flag).
fn read_chunk(
    stream: &mut TcpStream,
    index: usize,
    received: &Mutex<Vec<Vec<u8>>>,
    stop: &AtomicBool,
    deadline: Instant,
) -> bool {
    let mut buf = [0_u8; 64 * 1024];
    while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
        match stream.read(&mut buf) {
            Ok(0) => return false,
            Ok(n) => {
                record(received, index, &buf[..n]);
                return true;
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return false,
        }
    }
    false
}

fn play(
    mut stream: TcpStream,
    script: &[Step],
    index: usize,
    received: &Mutex<Vec<Vec<u8>>>,
    stop: &AtomicBool,
    started: Instant,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
    let _ = stream.set_nodelay(true);
    let end = started + LIFETIME;
    for step in script {
        if step.read_first {
            let deadline = Instant::now() + READ_WAIT;
            if !read_chunk(&mut stream, index, received, stop, deadline.min(end)) {
                return;
            }
        }
        match &step.act {
            Act::Send(bytes) => {
                if stream.write_all(bytes).is_err() {
                    return;
                }
            }
            Act::SendThenClose(bytes) => {
                let _ = stream.write_all(bytes);
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            Act::Close => {
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            Act::Silent => break,
        }
    }
    // Script done (or silent): keep reading, never answering, until the
    // client closes or the test ends.
    while read_chunk(&mut stream, index, received, stop, end) {}
}

/// Every prefix of `bytes` shorter than it (a frame cut off at every
/// length), at most `max` of them spread over the whole length.
pub fn truncations(bytes: &[u8], max: usize) -> Vec<Vec<u8>> {
    let len = bytes.len();
    if len == 0 {
        return Vec::new();
    }
    let step = len.div_ceil(max.max(1)).max(1);
    (0..len)
        .step_by(step)
        .map(|n| bytes[..n].to_vec())
        .collect()
}

/// `bytes` with one bit flipped at each of up to `max` positions spread
/// over the whole length.
pub fn bit_flips(bytes: &[u8], max: usize) -> Vec<Vec<u8>> {
    let len = bytes.len();
    if len == 0 {
        return Vec::new();
    }
    let step = len.div_ceil(max.max(1)).max(1);
    (0..len)
        .step_by(step)
        .enumerate()
        .map(|(i, at)| {
            let mut out = bytes.to_vec();
            out[at] ^= 1 << (i % 8);
            out
        })
        .collect()
}
