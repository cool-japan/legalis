//! Shared helpers for the legalis-net integration tests that the
//! `test_util` mock servers do not cover: a server that stalls before the
//! TLS handshake, and a re-run of a test binary under a hostile proxy
//! environment. HTTP(S) servers and the test PKI come from
//! `legalis_net::test_util`.

#![allow(dead_code)]

pub mod hostile;

use std::io::Read;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long the stalling server waits for its one connection.
pub const ACCEPT_DEADLINE: Duration = Duration::from_secs(10);

/// Build a test client from `options` with proxies disabled, so the tests do
/// not depend on `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` in the environment.
pub fn client(options: legalis_net::HttpClientOptions) -> reqwest::Client {
    options.no_proxy().build().expect("test client must build")
}

/// A server that accepts a connection, reads whatever the client sends and
/// then never answers until `finish` is called (or 30 s pass): it stalls
/// TLS handshakes and HTTP requests alike. It gives up after
/// [`ACCEPT_DEADLINE`] when no client connects.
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
    listener.set_nonblocking(true).expect("non-blocking");
    let (release, wait) = mpsc::channel::<()>();
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    let handle = std::thread::spawn(move || {
        let tcp = loop {
            match listener.accept() {
                Ok((tcp, _)) => break Some(tcp),
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break None,
            }
        };
        if let Some(mut tcp) = tcp {
            let _ = tcp.set_nonblocking(false);
            let _ = tcp.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf = [0_u8; 1024];
            let _ = tcp.read(&mut buf);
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
