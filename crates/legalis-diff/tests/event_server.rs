//! `realtime::EventServer` over real TLS connections, spoken to byte by byte.
#![cfg(feature = "event-server")]

use legalis_core::{Effect, EffectType, Statute};
use legalis_diff::realtime::{
    BearerToken, EventAccess, EventServer, EventServerOptions, RealtimeDiffServer, ServerSentEvents,
};
use legalis_diff::{Change, ChangeTarget, ChangeType};
use legalis_net::rustls::pki_types::ServerName;
use legalis_net::test_util::TestPki;
use legalis_net::tls::TlsServerOptions;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const TOKEN: &str = "a token of the tests";

struct Setup {
    pki: TestPki,
    events: ServerSentEvents,
    server: EventServer,
}

async fn setup(options: EventServerOptions) -> Setup {
    setup_with(options, BearerToken::new(TOKEN).expect("token")).await
}

async fn setup_with(options: EventServerOptions, access: impl EventAccess + 'static) -> Setup {
    let pki = TestPki::generate().expect("certificates");
    let tls = TlsServerOptions::from_pem(
        pki.server_cert_pem().as_bytes(),
        pki.server_key_pem().as_bytes(),
    )
    .expect("options");
    let events = ServerSentEvents::new();
    let address = "127.0.0.1:0".parse().expect("address");
    let server = EventServer::bind(address, &tls, events.clone(), access, options)
        .await
        .expect("listening");
    Setup {
        pki,
        events,
        server,
    }
}

struct Client {
    stream: TlsStream<TcpStream>,
    received: Vec<u8>,
}

async fn in_time<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("in time")
}

impl Client {
    async fn request(setup: &Setup, path: &str, headers: &str) -> Self {
        let config = setup
            .pki
            .tls_options()
            .client_config(&[b"http/1.1"])
            .expect("client");
        let tcp = TcpStream::connect(setup.server.local_addr())
            .await
            .expect("connected");
        let name = ServerName::try_from("localhost").expect("name");
        let mut stream = TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .expect("handshake");
        let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.expect("sent");
        Self {
            stream,
            received: Vec::new(),
        }
    }

    /// Reads up to and including `end`, and returns that.
    async fn until(&mut self, end: &str) -> String {
        loop {
            let found = self
                .received
                .windows(end.len())
                .position(|window| window == end.as_bytes());
            if let Some(at) = found {
                let rest = self.received.split_off(at + end.len());
                let text = std::mem::replace(&mut self.received, rest);
                return String::from_utf8_lossy(&text).into_owned();
            }
            assert!(self.more().await > 0, "the connection ended");
        }
    }

    async fn more(&mut self) -> usize {
        let mut buffer = [0; 4096];
        let count = in_time(self.stream.read(&mut buffer)).await.unwrap_or(0);
        self.received.extend_from_slice(&buffer[..count]);
        count
    }

    async fn is_closed(&mut self) -> bool {
        in_time(async { while self.more().await > 0 {} }).await;
        true
    }

    /// The next WebSocket frame of the server that is no ping: its opcode and
    /// payload (RFC 6455, 5.2). A server does not mask.
    async fn frame(&mut self) -> (u8, Vec<u8>) {
        loop {
            while self.received.len() < 4 && self.received.get(1).is_none_or(|n| *n > 0) {
                assert!(self.more().await > 0, "the connection ended");
            }
            let (header, length) = match self.received[1] {
                126 => (
                    4,
                    usize::from(u16::from_be_bytes([self.received[2], self.received[3]])),
                ),
                short => (2, usize::from(short)),
            };
            while self.received.len() < header + length {
                assert!(self.more().await > 0, "the connection ended");
            }
            assert_eq!(self.received[0] & 0x80, 0x80, "in one piece");
            let opcode = self.received[0] & 0x0F;
            let payload = self.received[header..header + length].to_vec();
            self.received.drain(..header + length);
            if opcode != 9 {
                return (opcode, payload);
            }
        }
    }
}

fn authorization() -> String {
    format!("Authorization: Bearer {TOKEN}\r\n")
}

fn law() -> Statute {
    Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"))
}

fn retitled(title: &str) -> Change {
    Change {
        change_type: ChangeType::Modified,
        target: ChangeTarget::Title,
        description: "Title was modified".to_string(),
        old_value: Some("Old".to_string()),
        new_value: Some(title.to_string()),
    }
}

/// The JSON of the next event, after checking its type, and its id.
async fn event(client: &mut Client, name: &str) -> (serde_json::Value, Option<String>) {
    client.until(&format!("event: {name}\n")).await;
    // The order of the lines of an event is free, so read all of it.
    let event = client.until("\n\n").await;
    let line = |field: &str| {
        event
            .lines()
            .find_map(|line| line.strip_prefix(field).map(str::to_string))
    };
    let data = line("data: ").expect("data");
    (serde_json::from_str(&data).expect("json"), line("id: "))
}

#[tokio::test]
async fn server_sent_events_arrive() {
    let setup = setup(EventServerOptions::default()).await;
    let editor = RealtimeDiffServer::new().with_events(setup.events.clone());
    let session = editor.create_session_with(law());

    let mut client = Client::request(&setup, "/statutes/law/events", &authorization()).await;
    let head = client.until("\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("text/event-stream"), "{head}");
    let first = editor
        .submit_change(&session, "a", retitled("New1"))
        .expect("accepted");
    editor
        .submit_change(&session, "b", retitled("New2"))
        .expect("a conflict");
    client.until("id: ").await;
    let id = client.until("\n").await.trim().to_string();
    let (data, _) = event(&mut client, "incremental").await;
    assert_eq!(data["update_id"], first.update_id);
    assert_eq!(data["diff"]["changes"][0]["new_value"], "New1");
    event(&mut client, "conflict").await;
    drop(client);

    // Coming back after the first one gives the second one.
    let headers = format!("{}Last-Event-ID: {id}\r\n", authorization());
    let mut client = Client::request(&setup, "/statutes/law/events", &headers).await;
    let conflict = client.until("}\n\n").await;
    assert!(conflict.contains("event: conflict\n"), "{conflict}");
    assert!(!conflict.contains("event: missed"), "{conflict}");

    let headers = format!("{}Last-Event-ID: unknown\r\n", authorization());
    let mut client = Client::request(&setup, "/statutes/law/events", &headers).await;
    let (data, _) = event(&mut client, "missed").await;
    assert_eq!(data, serde_json::json!({ "missed": null }));

    in_time(setup.server.shutdown()).await.expect("ended");
    assert!(client.is_closed().await);
}

#[tokio::test]
async fn a_web_socket_gets_the_updates() {
    let setup = setup(EventServerOptions::default()).await;
    let editor = RealtimeDiffServer::new().with_events(setup.events.clone());
    let session = editor.create_session_with(law());
    // The key and the answer are the example of RFC 6455, 1.3.
    let headers = format!(
        "{}Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
        authorization()
    );
    let mut client = Client::request(&setup, "/statutes/law/ws", &headers).await;
    let head = client.until("\r\n\r\n").await.to_lowercase();
    assert!(head.starts_with("http/1.1 101"), "{head}");
    assert!(
        head.contains(&"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_lowercase()),
        "{head}"
    );
    let update = editor
        .submit_change(&session, "a", retitled("New"))
        .expect("accepted");
    let (opcode, payload) = client.frame().await;
    assert_eq!(opcode, 1);
    let message: serde_json::Value = serde_json::from_slice(&payload).expect("json");
    assert_eq!(message["update"]["update_id"], update.update_id);
    let id = message["id"].as_str().expect("id").to_string();

    // A masked "close" from the client is answered with one.
    client
        .stream
        .write_all(&[0x88, 0x80, 1, 2, 3, 4])
        .await
        .expect("sent");
    assert_eq!(client.frame().await.0, 8);

    editor.end_session(&session).expect("ended");
    let path = format!("/statutes/law/ws?after={id}");
    let mut client = Client::request(&setup, &path, &headers).await;
    client.until("\r\n\r\n").await;
    let (_, payload) = client.frame().await;
    assert!(String::from_utf8_lossy(&payload).contains("SessionEnded"));
    in_time(setup.server.shutdown()).await.expect("ended");
    assert_eq!(client.frame().await.0, 8);
}

#[tokio::test]
async fn nobody_listens_without_consent() {
    let setup = setup(EventServerOptions::default()).await;
    let wrong = "Authorization: Bearer another token, wrong\r\n";
    let basic = format!("Authorization: Basic {TOKEN}\r\n");
    for headers in ["", wrong, &basic] {
        let mut client = Client::request(&setup, "/statutes/law/events", headers).await;
        let head = client.until("\r\n\r\n").await;
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");
    }
    let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                   Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
    let mut client = Client::request(&setup, "/statutes/law/ws", upgrade).await;
    assert!(client.until("\r\n\r\n").await.starts_with("HTTP/1.1 401"));
    assert_eq!(setup.events.subscriber_count("law"), 0);
    assert!(BearerToken::new("short").is_err());
}

#[tokio::test]
async fn consent_is_given_for_a_statute() {
    let only_law = |statute: &str, _: Option<&str>| statute == "law";
    let setup = setup_with(EventServerOptions::default(), only_law).await;
    for (statute, status) in [("law", "200"), ("other", "401")] {
        let path = format!("/statutes/{statute}/events");
        let mut client = Client::request(&setup, &path, "").await;
        let head = client.until("\r\n\r\n").await;
        assert!(head.starts_with(&format!("HTTP/1.1 {status}")), "{head}");
    }
}

#[tokio::test]
async fn silence_ends_a_connection_and_signs_of_life_keep_it() {
    let mut options = EventServerOptions::default();
    options.keep_alive = Duration::from_secs(1);
    options.max_connections = 1;
    let setup = setup(options).await;
    // A request that never ends holds the only place, until it is thrown out.
    let mut silent = Client::request(&setup, "/statutes/law/events", "X: ").await;
    assert!(silent.is_closed().await);
    let mut client = in_time(Client::request(
        &setup,
        "/statutes/law/events",
        &authorization(),
    ))
    .await;
    client.until("\r\n\r\n").await;
    // Longer than the three seconds of silence that end a connection.
    for _ in 0..4 {
        client.until(":\n\n").await;
    }
    assert_eq!(setup.events.subscriber_count("law"), 1);
    drop(client);
    in_time(async {
        while setup.events.subscriber_count("law") > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
