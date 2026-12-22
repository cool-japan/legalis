//! Interoperability of the Pure Rust X25519MLKEM768 group with OpenSSL, an
//! independent implementation, in both directions.
//!
//! The tests are `#[ignore]`d because they need an `openssl` binary of
//! version 3.5 or later (`openssl list -tls-groups` must name
//! `X25519MLKEM768`). They look for it in `LEGALIS_OPENSSL` and then on
//! `PATH`, and fail with a clear message when none is found. Run them with
//! `cargo nextest run -p legalis-net --features test-util --run-ignored
//! only --test openssl_interop`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use legalis_net::TlsOptions;
use legalis_net::rustls::NamedGroup;
use legalis_net::rustls::pki_types::ServerName;
use legalis_net::test_util::TestPki;
use legalis_net::tls::KeyExchangePolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(15);

/// Whether `binary` runs and lists X25519MLKEM768 among its TLS groups.
fn supports_hybrid(binary: &Path) -> bool {
    Command::new(binary)
        .args(["list", "-tls-groups"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("X25519MLKEM768")
        })
}

/// `LEGALIS_OPENSSL`, else the first `openssl` on `PATH` that supports
/// X25519MLKEM768.
fn find_openssl() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("LEGALIS_OPENSSL") {
        let path = PathBuf::from(explicit);
        return if supports_hybrid(&path) {
            Ok(path)
        } else {
            Err(format!(
                "LEGALIS_OPENSSL={} does not support X25519MLKEM768",
                path.display()
            ))
        };
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("openssl"))
        .filter(|candidate| candidate.is_file())
        .find(|candidate| supports_hybrid(candidate))
        .ok_or_else(|| {
            "no openssl binary with X25519MLKEM768 (OpenSSL 3.5 or later) on PATH; \
             set LEGALIS_OPENSSL"
                .to_string()
        })
}

/// A scratch directory under the system temporary directory, removed on
/// drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "legalis-net-openssl-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn write(&self, name: &str, contents: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.0.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A child process that is killed when dropped.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// Start `openssl s_server` on a free port offering only `groups`, serving
/// the test PKI's server certificate; wait until it accepts.
fn start_s_server(
    openssl: &Path,
    scratch: &Scratch,
    pki: &TestPki,
    groups: &str,
) -> Result<(Killed, u16), Box<dyn std::error::Error>> {
    let cert = scratch.write("server.pem", pki.server_cert_pem().as_bytes())?;
    let key = scratch.write("server.key", pki.server_key_pem().as_bytes())?;
    let port = free_port()?;
    let mut child = Killed(
        Command::new(openssl)
            .args(["s_server", "-accept"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("-cert")
            .arg(&cert)
            .arg("-key")
            .arg(&key)
            .args(["-groups", groups, "-tls1_3", "-www", "-naccept", "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().ok_or("no stdout")?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) if line.contains("ACCEPT") => {
                    let _ = ready_tx.send(());
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    ready_rx
        .recv_timeout(WAIT)
        .map_err(|_| "openssl s_server did not start")?;
    Ok((child, port))
}

/// Connect with `options`, send `GET /`, and return the negotiated group
/// and the start of the response.
async fn fetch(
    options: &TlsOptions,
    port: u16,
) -> Result<(NamedGroup, String), Box<dyn std::error::Error>> {
    let config = options.client_config(&[])?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let exchange = async {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let mut tls = connector
            .connect(ServerName::try_from("localhost")?, tcp)
            .await?;
        let group = tls
            .get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(|g| g.name())
            .ok_or("no group")?;
        tls.write_all(b"GET / HTTP/1.0\r\n\r\n").await?;
        let mut response = Vec::new();
        // s_server may close without close_notify; what was read counts.
        let _ = tls.read_to_end(&mut response).await;
        Ok::<_, Box<dyn std::error::Error>>((
            group,
            String::from_utf8_lossy(&response).into_owned(),
        ))
    };
    tokio::time::timeout(WAIT, exchange).await?
}

#[tokio::test]
#[ignore = "needs an openssl binary (3.5+) with X25519MLKEM768"]
async fn rustls_client_against_openssl_s_server_negotiates_x25519mlkem768() -> TestResult {
    let openssl = find_openssl()?;
    let scratch = Scratch::new()?;
    let pki = TestPki::generate()?;
    let (_server, port) = start_s_server(&openssl, &scratch, &pki, "X25519MLKEM768")?;
    let (group, response) = fetch(&pki.tls_options().require_post_quantum(), port).await?;
    assert_eq!(group, NamedGroup::X25519MLKEM768);
    assert!(response.starts_with("HTTP/1.0 200"), "{response}");
    Ok(())
}

#[tokio::test]
#[ignore = "needs an openssl binary (3.5+) with X25519MLKEM768"]
async fn rustls_client_falls_back_to_x25519_against_classical_openssl() -> TestResult {
    let openssl = find_openssl()?;
    let scratch = Scratch::new()?;
    let pki = TestPki::generate()?;
    let (_server, port) = start_s_server(&openssl, &scratch, &pki, "X25519")?;
    let (group, response) = fetch(&pki.tls_options(), port).await?;
    assert_eq!(group, NamedGroup::X25519);
    assert!(response.starts_with("HTTP/1.0 200"), "{response}");
    Ok(())
}

// Multi-threaded: the test thread blocks on the child process while the
// server task runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs an openssl binary (3.5+) with X25519MLKEM768"]
async fn openssl_s_client_against_rustls_server_negotiates_x25519mlkem768() -> TestResult {
    let openssl = find_openssl()?;
    let scratch = Scratch::new()?;
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::RequirePostQuantum);
    let ca = scratch.write("ca.pem", pki.ca_pem().as_bytes())?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let acceptor = tokio_rustls::TlsAcceptor::from(pki.server_config(&[])?);
    let server = tokio::spawn(async move {
        let work = async {
            let (tcp, _) = listener.accept().await?;
            let mut tls = acceptor.accept(tcp).await?;
            let group = tls
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .map(|g| g.name());
            let mut buf = [0_u8; 256];
            let read = tls.read(&mut buf).await?;
            tls.write_all(b"pong\n").await?;
            tls.shutdown().await?;
            Ok::<_, std::io::Error>((group, String::from_utf8_lossy(&buf[..read]).into_owned()))
        };
        tokio::time::timeout(WAIT, work)
            .await
            .map_err(|_| std::io::Error::other("deadline passed"))?
    });

    let mut child = Killed(
        Command::new(&openssl)
            .args(["s_client", "-connect"])
            .arg(format!("127.0.0.1:{port}"))
            .args(["-servername", "localhost", "-CAfile"])
            .arg(&ca)
            .args([
                "-verify_return_error",
                "-groups",
                "X25519MLKEM768",
                "-tls1_3",
                "-brief",
                "-ign_eof",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    if let Some(mut stdin) = child.0.stdin.take() {
        stdin.write_all(b"ping\n")?;
    }
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            return Err("openssl s_client did not finish".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.0.stdout.take() {
        std::io::Read::read_to_string(&mut out, &mut stdout)?;
    }
    if let Some(mut err) = child.0.stderr.take() {
        std::io::Read::read_to_string(&mut err, &mut stderr)?;
    }
    let (group, received) = server.await??;
    assert_eq!(group, Some(NamedGroup::X25519MLKEM768), "{stderr}");
    assert_eq!(received, "ping\n");
    assert!(stdout.contains("pong"), "{stdout}\n{stderr}");
    assert!(status.success(), "{stderr}");
    assert!(stderr.contains("X25519MLKEM768"), "{stderr}");
    Ok(())
}
