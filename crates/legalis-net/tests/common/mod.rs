//! Shared helpers for the legalis-net integration tests: in-process HTTP and
//! HTTPS servers on 127.0.0.1 and the test PKI under `tests/data/`.
//!
//! The PEM files in `tests/data/` were generated once with the OpenSSL
//! command line (P-256 keys, 100-year validity). The CA private key was
//! discarded; to renew, regenerate all three files:
//!
//! ```text
//! openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out ca.key
//! openssl req -x509 -new -key ca.key -sha256 -days 36500 \
//!     -subj "/CN=legalis-net test CA" \
//!     -addext "basicConstraints=critical,CA:TRUE" \
//!     -addext "keyUsage=critical,keyCertSign,cRLSign" -out ca.pem
//! openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out leaf.key
//! openssl req -new -key leaf.key -subj "/CN=localhost" -out leaf.csr
//! printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n' > leaf.ext
//! openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
//!     -sha256 -days 36500 -extfile leaf.ext -out leaf.pem
//! ```
//!
//! Only `ca.pem`, `leaf.pem` and `leaf.key` are kept.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// Path of a file under `tests/data/`.
pub fn data_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name)
}

/// The test CA certificate in PEM form.
pub fn ca_pem() -> Vec<u8> {
    std::fs::read(data_path("ca.pem")).expect("tests/data/ca.pem must be readable")
}

const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a test server waits for its one connection. A client that never
/// reaches the server (for example because it was routed to a proxy) makes
/// `join`/`finish` return an error after this long instead of hanging.
pub const ACCEPT_DEADLINE: Duration = Duration::from_secs(10);

/// Build a test client from `options` with proxies disabled, so the tests do
/// not depend on `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` in the environment.
pub fn client(options: legalis_net::HttpClientOptions) -> reqwest::Client {
    options.no_proxy().build().expect("test client must build")
}

/// Accept one connection, polling until `deadline`.
///
/// The listener is switched to non-blocking mode; the accepted stream is put
/// back into blocking mode (on macOS it inherits `O_NONBLOCK`), so the
/// read/write timeouts set by the callers behave as usual.
pub fn accept_until(listener: &TcpListener, deadline: Instant) -> Result<TcpStream, String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking: {e}"))?;
    loop {
        match listener.accept() {
            Ok((tcp, _)) => {
                tcp.set_nonblocking(false)
                    .map_err(|e| format!("set_nonblocking(false): {e}"))?;
                return Ok(tcp);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("no connection before the accept deadline".to_string());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(format!("accept: {e}")),
        }
    }
}

/// Read an HTTP/1.1 request head (up to and including the blank line).
fn read_request_head<R: Read>(stream: &mut R) -> std::io::Result<String> {
    let mut buf = Vec::new();
    let mut byte = [0_u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut byte)?;
        if n == 0 {
            break;
        }
        buf.push(byte[0]);
        if buf.len() > 64 * 1024 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn ok_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

/// A one-shot in-process server; `join` yields the request head it received
/// or a description of the failure it observed.
pub struct OneShotServer {
    pub addr: SocketAddr,
    handle: JoinHandle<Result<String, String>>,
}

impl OneShotServer {
    pub fn join(self) -> Result<String, String> {
        self.handle
            .join()
            .unwrap_or_else(|_| Err("server thread panicked".to_string()))
    }
}

fn server_config(alpn: Vec<Vec<u8>>) -> Arc<rustls::ServerConfig> {
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(data_path("leaf.pem"))
        .expect("leaf.pem must be readable")
        .collect::<Result<_, _>>()
        .expect("leaf.pem must parse");
    let key = PrivateKeyDer::from_pem_file(data_path("leaf.key")).expect("leaf.key must parse");
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
        oxitls_rustcrypto_provider::provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("server protocol versions")
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .expect("server certificate and key must load");
    config.alpn_protocols = alpn;
    Arc::new(config)
}

/// Spawn an HTTPS server (rustls, Pure Rust provider) that serves exactly one
/// connection and answers `200 OK` with `body`.
pub fn spawn_tls_server(body: &'static str) -> OneShotServer {
    spawn_tls_server_with_alpn(body, vec![b"http/1.1".to_vec()])
}

/// Like [`spawn_tls_server`], with the server's ALPN protocol list given.
pub fn spawn_tls_server_with_alpn(body: &'static str, alpn: Vec<Vec<u8>>) -> OneShotServer {
    let config = server_config(alpn);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local addr");
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    let handle = std::thread::spawn(move || -> Result<String, String> {
        let tcp = accept_until(&listener, deadline)?;
        tcp.set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        tcp.set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let conn = rustls::ServerConnection::new(config).map_err(|e| e.to_string())?;
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        // The first read drives the handshake; a client that rejects our
        // certificate makes it fail here, which is an expected outcome.
        let head = read_request_head(&mut tls).map_err(|e| format!("handshake/read: {e}"))?;
        tls.write_all(ok_response(body).as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        tls.conn.send_close_notify();
        tls.flush().map_err(|e| format!("flush: {e}"))?;
        Ok(head)
    });
    OneShotServer { addr, handle }
}

/// Spawn a plain-HTTP server that serves exactly one connection, answers
/// `200 OK` with `body` and returns the request head it received.
pub fn spawn_http_server(body: &'static str) -> OneShotServer {
    spawn_http_server_with_deadline(body, ACCEPT_DEADLINE)
}

/// Like [`spawn_http_server`], giving up when no client connects within
/// `wait`.
pub fn spawn_http_server_with_deadline(body: &'static str, wait: Duration) -> OneShotServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local addr");
    let deadline = Instant::now() + wait;
    let handle = std::thread::spawn(move || -> Result<String, String> {
        let mut tcp = accept_until(&listener, deadline)?;
        tcp.set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let head = read_request_head(&mut tcp).map_err(|e| format!("read: {e}"))?;
        tcp.write_all(ok_response(body).as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        Ok(head)
    });
    OneShotServer { addr, handle }
}

/// A server that accepts a connection, reads whatever the client sends and
/// then never answers until `release` is signalled (or 30 s pass). It gives
/// up after [`ACCEPT_DEADLINE`] when no client connects.
pub struct SilentServer {
    pub addr: SocketAddr,
    release: mpsc::Sender<()>,
    handle: JoinHandle<()>,
}

impl SilentServer {
    pub fn finish(self) {
        let _ = self.release.send(());
        let _ = self.handle.join();
    }
}

pub fn spawn_silent_server() -> SilentServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local addr");
    let (release, wait) = mpsc::channel::<()>();
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    let handle = std::thread::spawn(move || {
        if let Ok(mut tcp) = accept_until(&listener, deadline) {
            let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
            let _ = read_request_head(&mut tcp);
            let _ = wait.recv_timeout(Duration::from_secs(30));
            drop::<TcpStream>(tcp);
        }
    });
    SilentServer {
        addr,
        release,
        handle,
    }
}

/// Spawn a detached server that answers every request with a redirect to
/// itself, forever.
pub fn spawn_redirect_loop_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        let mut counter: u64 = 0;
        while let Ok((mut tcp, _)) = listener.accept() {
            let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
            let _ = read_request_head(&mut tcp);
            counter += 1;
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: /hop{counter}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = tcp.write_all(response.as_bytes());
        }
    });
    addr
}

/// Re-run the current test binary (skipping `skip_test`, the caller) with
/// `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` (both spellings) pointing at a
/// port that refuses connections, and assert that the run succeeds within
/// two minutes. The variables are set on the child process only.
///
/// This pins two properties of the suite: test clients do not route through
/// environment proxies, and no server helper blocks forever.
pub fn rerun_self_with_hostile_proxy_env(skip_test: &str) {
    use std::process::{Command, Stdio};

    let exe = std::env::current_exe().expect("current test binary");
    let refusing = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let proxy = format!("http://{}", refusing.local_addr().expect("local addr"));
    drop(refusing);

    let mut command = Command::new(exe);
    command
        .args(["--skip", skip_test, "--test-threads", "1"])
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, &proxy);
    }
    let mut child = command.spawn().expect("child test run must start");

    // Drain both pipes on their own threads so a chatty child cannot block
    // on a full pipe while we poll for its exit.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().expect("child status") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the test suite hung under a hostile proxy environment");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    assert!(
        status.success(),
        "child run with proxy {proxy} failed:\n{stdout}\n{stderr}"
    );
}
