//! The test-util mock servers themselves: line protocols with implicit TLS
//! and STARTTLS, mismatches, blocks, UDP, HTTP request recording, resets
//! and shutdown.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use legalis_net::test_util::{
    LineMatch, MockHttpServer, MockLineServer, MockResponse, MockUdpSink, TestPki,
};

const WAIT: Duration = Duration::from_secs(5);

fn connect(addr: std::net::SocketAddr) -> TcpStream {
    let tcp = TcpStream::connect(addr).expect("connect");
    tcp.set_read_timeout(Some(WAIT)).expect("timeout");
    tcp
}

/// Read one CRLF line from a stream (byte by byte, so nothing is buffered
/// past the line before a TLS upgrade).
fn read_line(stream: &mut impl Read) -> String {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    while stream.read(&mut byte).expect("read") == 1 {
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    String::from_utf8_lossy(&line)
        .trim_end_matches('\r')
        .to_string()
}

fn smtp_like(pki: TestPki) -> MockLineServer {
    MockLineServer::builder()
        .tls(pki)
        .greeting(["220 mock ESMTP"])
        .expect(
            LineMatch::prefix_ignore_case("EHLO"),
            ["250-mock", "250 STARTTLS"],
        )
        .expect(LineMatch::exact("STARTTLS"), ["220 go ahead"])
        .then_upgrade_tls()
        .expect(
            LineMatch::prefix_ignore_case("EHLO"),
            ["250-mock", "250 AUTH PLAIN"],
        )
        .expect(LineMatch::exact("DATA"), ["354 end with ."])
        .expect_block(LineMatch::exact("."), ["250 queued"])
        .expect(LineMatch::exact("QUIT"), ["221 bye"])
        .then_close()
        .on(LineMatch::exact("NOOP"), ["250 ok"])
        .start()
        .expect("server")
}

#[test]
fn starttls_upgrade_with_rustls_client() {
    let pki = TestPki::generate().expect("pki");
    let server = smtp_like(pki.clone());
    let mut tcp = connect(server.addr());
    assert_eq!(read_line(&mut tcp), "220 mock ESMTP");
    tcp.write_all(b"EHLO me\r\n").expect("write");
    assert_eq!(read_line(&mut tcp), "250-mock");
    assert_eq!(read_line(&mut tcp), "250 STARTTLS");
    tcp.write_all(b"NOOP\r\n").expect("write");
    assert_eq!(read_line(&mut tcp), "250 ok");
    tcp.write_all(b"STARTTLS\r\n").expect("write");
    assert_eq!(read_line(&mut tcp), "220 go ahead");

    let config = server
        .tls_options()
        .expect("tls options")
        .client_config(&[])
        .expect("client config");
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("name");
    let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    tls.write_all(b"EHLO me\r\n").expect("handshake + write");
    assert_eq!(read_line(&mut tls), "250-mock");
    assert_eq!(read_line(&mut tls), "250 AUTH PLAIN");
    tls.write_all(b"DATA\r\n").expect("write");
    assert_eq!(read_line(&mut tls), "354 end with .");
    tls.write_all(b"Subject: hi\r\n\r\nbody\r\n.\r\n")
        .expect("write");
    assert_eq!(read_line(&mut tls), "250 queued");
    tls.write_all(b"QUIT\r\n").expect("write");
    assert_eq!(read_line(&mut tls), "221 bye");

    let transcripts = server.wait_for_transcripts(1, WAIT).expect("transcript");
    let t = &transcripts[0];
    assert!(t.script_completed(), "{t:?}");
    assert!(t.is_tls());
    assert_eq!(t.error(), None);
    assert!(t.received().contains(&"Subject: hi".to_string()));
    assert_eq!(t.received().last().map(String::as_str), Some("QUIT"));
}

#[test]
fn implicit_tls_greets_after_the_handshake() {
    let server = MockLineServer::builder()
        .implicit_tls()
        .greeting(["* OK ready"])
        .expect(LineMatch::exact("a1 LOGOUT"), ["* BYE"])
        .then_close()
        .start()
        .expect("server");
    let config = server
        .tls_options()
        .expect("generated pki")
        .client_config(&[])
        .expect("config");
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").expect("name");
    let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let mut tls = rustls::StreamOwned::new(conn, connect(server.addr()));
    assert_eq!(read_line(&mut tls), "* OK ready");
    tls.write_all(b"a1 LOGOUT\r\n").expect("write");
    assert_eq!(read_line(&mut tls), "* BYE");
    let t = server.wait_for_transcripts(1, WAIT).expect("transcript");
    assert!(t[0].is_tls() && t[0].script_completed());
}

#[test]
fn untrusted_client_fails_the_implicit_tls_handshake() {
    let server = MockLineServer::builder()
        .implicit_tls()
        .greeting(["hello"])
        .start()
        .expect("server");
    // Trust a different CA.
    let other = TestPki::generate().expect("pki");
    let config = other.tls_options().client_config(&[]).expect("config");
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("name");
    let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let mut tls = rustls::StreamOwned::new(conn, connect(server.addr()));
    let mut buf = [0_u8; 8];
    assert!(tls.read(&mut buf).is_err(), "the handshake must fail");
    drop(tls);
    let t = server.wait_for_transcripts(1, WAIT).expect("transcript");
    assert!(
        t[0].error().is_some_and(|e| e.contains("TLS handshake")),
        "{t:?}"
    );
}

#[test]
fn unexpected_line_is_answered_recorded_and_closes() {
    let server = MockLineServer::builder()
        .expect(LineMatch::prefix("get "), ["VALUE k 0 1", "v", "END"])
        .on_mismatch("ERROR")
        .start()
        .expect("server");
    let mut tcp = connect(server.addr());
    tcp.write_all(b"delete k\r\n").expect("write");
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read");
    assert_eq!(line, "ERROR\r\n");
    line.clear();
    assert_eq!(reader.read_line(&mut line).expect("eof"), 0);
    let t = server.wait_for_transcripts(1, WAIT).expect("transcript");
    assert!(!t[0].script_completed());
    assert!(
        t[0].error().is_some_and(|e| e.contains("delete k")),
        "{t:?}"
    );
}

#[test]
fn computed_replies_and_multiple_connections() {
    let server = MockLineServer::builder()
        .on_with(LineMatch::prefix("ECHO "), |line| {
            vec![line[5..].to_uppercase()]
        })
        .start()
        .expect("server");
    for word in ["one", "two"] {
        let mut tcp = connect(server.addr());
        tcp.write_all(format!("ECHO {word}\r\n").as_bytes())
            .expect("write");
        assert_eq!(read_line(&mut tcp), word.to_uppercase());
    }
    let t = server.wait_for_transcripts(2, WAIT).expect("transcripts");
    assert_eq!(t.len(), 2);
}

#[test]
fn udp_sink_collects_datagrams() {
    let sink = MockUdpSink::start().expect("sink");
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
    for i in 0..3 {
        socket
            .send_to(
                format!("<13>1 - host app - - - msg {i}").as_bytes(),
                sink.addr(),
            )
            .expect("send");
    }
    let got = sink.wait_for(3, WAIT).expect("datagrams");
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].from(), socket.local_addr().expect("addr"));
    assert!(got[2].text().ends_with("msg 2"));
}

#[test]
fn waits_have_deadlines() {
    let sink = MockUdpSink::start().expect("sink");
    let started = Instant::now();
    let err = sink
        .wait_for(1, Duration::from_millis(100))
        .expect_err("nothing arrives");
    assert!(err.is_timeout());
    assert!(started.elapsed() < Duration::from_secs(2));
    let server = MockHttpServer::start().expect("server");
    assert!(
        server
            .wait_for_requests(1, Duration::from_millis(50))
            .is_err()
    );
}

#[test]
fn http_server_records_requests_and_unmatched_routes() {
    let server = MockHttpServer::start().expect("server");
    server
        .on_prefix("*", "/api/")
        .respond_with(|req| MockResponse::text(200, format!("{} {}", req.method(), req.path())));
    let mut tcp = connect(server.addr());
    tcp.write_all(b"PUT /api/x?y=1 HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n")
        .expect("write");
    let mut reply = String::new();
    tcp.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
    assert!(reply.ends_with("PUT /api/x"), "{reply}");

    let mut tcp = connect(server.addr());
    tcp.write_all(b"GET /other HTTP/1.1\r\nHost: h\r\n\r\n")
        .expect("write");
    let mut reply = String::new();
    tcp.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 404"), "{reply}");

    let requests = server.wait_for_requests(2, WAIT).expect("requests");
    assert_eq!(requests[0].query(), Some("y=1"));
    assert_eq!(requests[0].body(), b"abcde");
    assert_eq!(requests[0].header("HOST"), Some("h"));
    assert!(server.failures().iter().any(|f| f.contains("/other")));
}

#[test]
fn reset_sends_rst_not_fin() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/r").respond(MockResponse::reset());
    server.on("GET", "/c").respond(MockResponse::close());
    let mut tcp = connect(server.addr());
    tcp.write_all(b"GET /r HTTP/1.1\r\n\r\n").expect("write");
    let mut buf = [0_u8; 16];
    let err = tcp.read(&mut buf).expect_err("reset");
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);

    let mut tcp = connect(server.addr());
    tcp.write_all(b"GET /c HTTP/1.1\r\n\r\n").expect("write");
    assert_eq!(tcp.read(&mut buf).expect("clean close"), 0);
}

#[test]
fn dropping_a_server_stops_it_promptly() {
    let server = MockHttpServer::start().expect("server");
    let addr = server.addr();
    server
        .on("GET", "/slow")
        .respond(MockResponse::ok().delay(Duration::from_secs(30)));
    let mut tcp = connect(addr);
    tcp.write_all(b"GET /slow HTTP/1.1\r\n\r\n").expect("write");
    server.wait_for_requests(1, WAIT).expect("request");
    let started = Instant::now();
    drop(server);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    // The in-flight delay ends on shutdown, the answer is still written.
    let mut reply = String::new();
    tcp.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
}

#[test]
fn empty_response_script_answers_500_and_records_a_failure() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/e").respond_sequence([]);
    let mut tcp = connect(server.addr());
    tcp.write_all(b"GET /e HTTP/1.1\r\n\r\n").expect("write");
    let mut reply = String::new();
    tcp.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 500"), "{reply}");
    assert!(
        server
            .failures()
            .iter()
            .any(|f| f.contains("empty response script"))
    );
}
