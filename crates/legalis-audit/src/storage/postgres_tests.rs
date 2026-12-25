use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn stated_ssl_mode_reads_both_connection_string_forms() {
    assert_eq!(stated_ssl_mode("host=a user=b"), None);
    assert_eq!(
        stated_ssl_mode("host=a sslmode=disable user=b").as_deref(),
        Some("disable")
    );
    assert_eq!(
        stated_ssl_mode("host=a sslmode = 'prefer'").as_deref(),
        Some("prefer")
    );
    assert_eq!(
        stated_ssl_mode("password='x sslmode=disable' host=a").as_deref(),
        None,
        "a quoted value is not a setting"
    );
    assert_eq!(
        stated_ssl_mode("postgres://u@h/db?sslmode=disable&x=1").as_deref(),
        Some("disable")
    );
    assert_eq!(stated_ssl_mode("postgresql://u@h/db").as_deref(), None);
    assert_eq!(stated_ssl_mode("host='unterminated"), None);
}

#[test]
fn settings_are_appended_so_they_win() {
    assert_eq!(
        with_settings("host=a sslmode=disable", "require", Duration::from_secs(3)),
        "host=a sslmode=disable sslmode=require connect_timeout=3"
    );
    assert_eq!(
        with_settings("postgres://u@h/db", "require", Duration::from_millis(10)),
        "postgres://u@h/db?sslmode=require&connect_timeout=1"
    );
    assert_eq!(
        with_settings("postgres://u@h/db?x=1", "disable", Duration::from_secs(5)),
        "postgres://u@h/db?x=1&sslmode=disable&connect_timeout=5"
    );
}

#[test]
fn options_say_whether_they_allow_cleartext() {
    assert!(!PostgresConnectOptions::new().allows_cleartext());
    assert!(
        PostgresConnectOptions::new()
            .allow_cleartext_insecure()
            .allows_cleartext()
    );
    assert!(
        PostgresConnectOptions::new()
            .cleartext_only_insecure()
            .allows_cleartext()
    );
}

/// A server that declines TLS ('N' to the SSLRequest) and records whether
/// the client then sent a clear-text startup message.
fn tls_declining_server() -> (String, std::thread::JoinHandle<Option<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut request = [0u8; 8];
        stream.read_exact(&mut request).ok()?;
        // SSLRequest: length 8, code 80877103.
        if request != [0, 0, 0, 8, 4, 210, 22, 47] {
            return Some(request.to_vec());
        }
        stream.write_all(b"N").ok()?;
        let mut after = Vec::new();
        let mut buf = [0u8; 256];
        match stream.read(&mut buf) {
            Ok(n) if n > 0 => after.extend_from_slice(&buf[..n]),
            _ => {}
        }
        Some(after)
    });
    (
        format!("host=127.0.0.1 port={port} user=audit dbname=audit"),
        handle,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn tls_is_required_by_default() {
    // 0.1.6 connected with NoTls and sent the startup message (user name,
    // database) and then the audit records in clear text.
    let (conn, server) = tls_declining_server();
    let err = PostgresStorage::new(&conn)
        .await
        .expect_err("a server without TLS is refused");
    assert!(matches!(err, AuditError::StorageError(_)), "{err:?}");
    let after = server.join().expect("server").unwrap_or_default();
    assert!(
        after.is_empty(),
        "no clear-text startup message after TLS was declined: {after:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_explicit_sslmode_require_in_the_string_is_kept() {
    let (conn, server) = tls_declining_server();
    let conn = format!("{conn} sslmode=require");
    assert!(PostgresStorage::new(&conn).await.is_err());
    let after = server.join().expect("server").unwrap_or_default();
    assert!(after.is_empty());
}

/// Runs against a real server named by `LEGALIS_AUDIT_POSTGRES_URL` (for
/// example `host=127.0.0.1 user=postgres password=... dbname=audit_test
/// sslmode=disable`); skipped when it is unset. The database is written to.
#[test]
fn integration_against_a_real_server() {
    let Ok(url) = std::env::var("LEGALIS_AUDIT_POSTGRES_URL") else {
        return;
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let storage = rt
        .block_on(PostgresStorage::new(&url))
        .expect("connect to LEGALIS_AUDIT_POSTGRES_URL");
    assert_eq!(rt.block_on(storage.schema_version()).expect("version"), 2);
    rt.block_on(async {
        let missing = Uuid::from_u128(3);
        assert!(matches!(
            storage.get_async(missing).await,
            Err(AuditError::RecordNotFound(id)) if id == missing
        ));
    });
    let before = rt.block_on(storage.count_async()).expect("count");
    let mut trail = crate::AuditTrail::with_storage(Box::new(storage));
    let mut ids = Vec::new();
    for n in 0..3 {
        ids.push(
            trail
                .record(crate::storage::sql::conformance::record(n))
                .expect("record"),
        );
    }
    assert_eq!(trail.try_count().expect("count"), before + 3);
    let all = trail
        .query(&crate::query::QueryBuilder::new())
        .expect("all");
    let tail: Vec<Uuid> = all.iter().rev().take(3).rev().map(|r| r.id).collect();
    assert_eq!(tail, ids);
    for r in &all[all.len() - 3..] {
        assert!(r.verify(), "exact timestamp kept");
    }
}
