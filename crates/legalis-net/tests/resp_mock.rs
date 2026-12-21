//! The RESP2 mock server, driven by the workspace's `redis` crate and by
//! raw RESP frames.

use std::io::{Read, Write};
use std::time::Duration;

use legalis_net::test_util::resp::MockRedisServer;
use redis::AsyncCommands;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect(url: &str) -> redis::RedisResult<redis::aio::MultiplexedConnection> {
    let config = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Some(Duration::from_secs(5)))
        .set_response_timeout(Some(Duration::from_secs(5)));
    redis::Client::open(url)?
        .get_multiplexed_async_connection_with_config(&config)
        .await
}

#[tokio::test]
async fn redis_crate_strings_hashes_counters_and_publish() -> TestResult {
    let server = MockRedisServer::start()?;
    let mut con = connect(&server.url()).await?;

    let pong: String = redis::cmd("PING").query_async(&mut con).await?;
    assert_eq!(pong, "PONG");

    let () = con.set("greeting", "hello").await?;
    let got: Option<String> = con.get("greeting").await?;
    assert_eq!(got.as_deref(), Some("hello"));
    let missing: Option<String> = con.get("absent").await?;
    assert_eq!(missing, None);

    // SET NX only sets a missing key.
    let first: Option<String> = redis::cmd("SET")
        .arg("lock")
        .arg("a")
        .arg("NX")
        .arg("PX")
        .arg(5000)
        .query_async(&mut con)
        .await?;
    assert_eq!(first.as_deref(), Some("OK"));
    let second: Option<String> = redis::cmd("SET")
        .arg("lock")
        .arg("b")
        .arg("NX")
        .query_async(&mut con)
        .await?;
    assert_eq!(second, None);

    let n: i64 = con.incr("hits", 1).await?;
    assert_eq!(n, 1);
    let n: i64 = redis::cmd("INCR").arg("hits").query_async(&mut con).await?;
    assert_eq!(n, 2);
    let err = redis::cmd("INCR")
        .arg("greeting")
        .query_async::<i64>(&mut con)
        .await
        .err()
        .ok_or("non-integer")?;
    assert!(err.to_string().contains("not an integer"), "{err}");

    let added: i64 = redis::cmd("HSET")
        .arg("case:1")
        .arg("status")
        .arg("open")
        .arg("court")
        .arg("tokyo")
        .query_async(&mut con)
        .await?;
    assert_eq!(added, 2);
    let updated: i64 = con.hset("case:1", "status", "closed").await?;
    assert_eq!(updated, 0, "an existing field is updated, not added");
    let status: Option<String> = con.hget("case:1", "status").await?;
    assert_eq!(status.as_deref(), Some("closed"));
    let all: std::collections::HashMap<String, String> = con.hgetall("case:1").await?;
    assert_eq!(all.get("court").map(String::as_str), Some("tokyo"));
    let wrong = con
        .get::<_, String>("case:1")
        .await
        .err()
        .ok_or("WRONGTYPE")?;
    assert!(wrong.to_string().contains("WRONGTYPE"), "{wrong}");

    let exists: i64 = con.exists(&["greeting", "case:1", "absent"]).await?;
    assert_eq!(exists, 2);
    let deleted: i64 = con.del(&["greeting", "absent"]).await?;
    assert_eq!(deleted, 1);

    let receivers: i64 = con.publish("events", "statute-updated").await?;
    assert_eq!(receivers, 0);
    let _: i64 = con.publish("events", "again").await?;
    assert_eq!(server.publish_count("events"), 2);
    assert_eq!(
        server.published()[0],
        ("events".to_string(), b"statute-updated".to_vec())
    );
    Ok(())
}

#[tokio::test]
async fn expiry_with_ex_expire_and_ttl() -> TestResult {
    let server = MockRedisServer::start()?;
    let mut con = connect(&server.url()).await?;
    let () = redis::cmd("SET")
        .arg("session")
        .arg("x")
        .arg("EX")
        .arg(60)
        .query_async(&mut con)
        .await?;
    // The redis crate's set_ex uses SETEX.
    let () = con.set_ex("other", "z", 90).await?;
    let ttl: i64 = con.ttl("other").await?;
    assert_eq!(ttl, 90);
    let ttl: i64 = con.ttl("session").await?;
    assert_eq!(ttl, 60);
    let ttl: i64 = con.ttl("absent").await?;
    assert_eq!(ttl, -2);
    let () = con.set("persistent", "y").await?;
    let ttl: i64 = con.ttl("persistent").await?;
    assert_eq!(ttl, -1);
    let set: bool = con.expire("persistent", 5).await?;
    assert!(set);

    server.advance(Duration::from_secs(30));
    let ttl: i64 = con.ttl("session").await?;
    assert_eq!(ttl, 30);
    let gone: Option<String> = con.get("persistent").await?;
    assert_eq!(gone, None);
    server.advance(Duration::from_secs(31));
    let gone: Option<String> = con.get("session").await?;
    assert_eq!(gone, None);
    Ok(())
}

#[tokio::test]
async fn password_and_database_selection() -> TestResult {
    let server = MockRedisServer::builder().password("r3dis-pw").start()?;
    let refused = connect(&server.url()).await;
    // The connection is established; the first command needs AUTH.
    let mut anonymous = refused?;
    let err = redis::cmd("GET")
        .arg("k")
        .query_async::<Option<String>>(&mut anonymous)
        .await
        .err()
        .ok_or("NOAUTH")?;
    assert!(err.to_string().contains("NOAUTH"), "{err}");

    let wrong = connect(&server.url_with_password("nope"))
        .await
        .err()
        .ok_or("WRONGPASS")?;
    assert!(
        wrong.to_string().to_ascii_lowercase().contains("wrongpass")
            || wrong.kind() == redis::ErrorKind::AuthenticationFailed,
        "{wrong}"
    );

    let mut db2 = connect(&format!("{}2", server.url_with_password("r3dis-pw"))).await?;
    let () = db2.set("k", "in-db-2").await?;
    let mut db0 = connect(&server.url_with_password("r3dis-pw")).await?;
    let other: Option<String> = db0.get("k").await?;
    assert_eq!(other, None, "databases are separate");
    let same: Option<String> = db2.get("k").await?;
    assert_eq!(same.as_deref(), Some("in-db-2"));
    Ok(())
}

#[tokio::test]
async fn pipelining_through_the_redis_crate() -> TestResult {
    let server = MockRedisServer::start()?;
    let mut con = connect(&server.url()).await?;
    let (a, b, c): (String, i64, Option<String>) = redis::pipe()
        .cmd("SET")
        .arg("p")
        .arg("1")
        .ignore()
        .cmd("GET")
        .arg("p")
        .cmd("INCR")
        .arg("p")
        .cmd("GET")
        .arg("q")
        .query_async(&mut con)
        .await?;
    assert_eq!((a.as_str(), b, c), ("1", 2, None));
    Ok(())
}

fn exchange(stream: &mut std::net::TcpStream, request: &[u8], expected: &[u8]) -> TestResult {
    stream.write_all(request)?;
    let mut got = vec![0_u8; expected.len()];
    stream.read_exact(&mut got)?;
    assert_eq!(
        String::from_utf8_lossy(&got),
        String::from_utf8_lossy(expected)
    );
    Ok(())
}

#[test]
fn raw_frames_pipelining_inline_commands_and_errors() -> TestResult {
    let server = MockRedisServer::start()?;
    let mut tcp = std::net::TcpStream::connect(server.addr())?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;

    // Three commands in one write: answered in order.
    exchange(
        &mut tcp,
        b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$5\r\nv\r\nx!\r\n*2\r\n$3\r\nGET\r\n$1\r\nk\r\n*1\r\n$4\r\nPING\r\n",
        b"+OK\r\n$5\r\nv\r\nx!\r\n+PONG\r\n",
    )?;
    // Inline command form.
    exchange(&mut tcp, b"EXISTS k k missing\r\n", b":2\r\n")?;
    // Unknown commands are errors that keep the connection open.
    exchange(
        &mut tcp,
        b"*1\r\n$7\r\nNOTACMD\r\n",
        b"-ERR unknown command 'NOTACMD', with args beginning with: \r\n",
    )?;
    exchange(
        &mut tcp,
        b"*2\r\n$6\r\nSELECT\r\n$2\r\n99\r\n",
        b"-ERR DB index is out of range\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*2\r\n$4\r\nHGET\r\n$1\r\nk\r\n",
        b"-ERR wrong number of arguments for 'hget' command\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n",
        b"+OK\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*5\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n$2\r\nEX\r\n$1\r\n0\r\n",
        b"-ERR invalid expire time in 'set' command\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*4\r\n$4\r\nHSET\r\n$1\r\nh\r\n$1\r\nf\r\n$1\r\n1\r\n",
        b":1\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*2\r\n$7\r\nHGETALL\r\n$1\r\nh\r\n",
        b"*2\r\n$1\r\nf\r\n$1\r\n1\r\n",
    )?;
    exchange(
        &mut tcp,
        b"*2\r\n$7\r\nHGETALL\r\n$4\r\nnone\r\n",
        b"*0\r\n",
    )?;
    exchange(&mut tcp, b"*1\r\n$4\r\nQUIT\r\n", b"+OK\r\n")?;

    // A malformed frame is a protocol error and closes the connection.
    let mut bad = std::net::TcpStream::connect(server.addr())?;
    bad.set_read_timeout(Some(Duration::from_secs(5)))?;
    bad.write_all(b"*1\r\n$x\r\n")?;
    let mut reply = String::new();
    bad.read_to_string(&mut reply)?;
    assert!(reply.starts_with("-ERR Protocol error"), "{reply}");

    let commands = server.commands();
    assert!(
        commands
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("SET"))
    );
    Ok(())
}
