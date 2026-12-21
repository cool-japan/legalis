//! LDAP client against the mock directory server: TLS modes, binds,
//! searches, the authentication flow, and every scripted failure.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::ldap::{
    Filter, GroupSearch, LdapAuthenticator, LdapClient, LdapClientBuilder, LdapCredentials,
    LdapError, LdapTimeouts, LdapTlsMode, ResultCode, SearchRequest, SearchScope,
};
use legalis_net::test_util::TestPki;
use legalis_net::test_util::ldap::{
    DirectoryEntry, LdapFault, LdapRequestKind, MockLdapServer, MockLdapServerBuilder,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BASE: &str = "dc=example,dc=org";
const PEOPLE: &str = "ou=people,dc=example,dc=org";
const SERVICE_DN: &str = "cn=svc,dc=example,dc=org";
const SERVICE_PASSWORD: &str = "svc-Pa55";
const ALICE_DN: &str = "uid=alice,ou=people,dc=example,dc=org";
const ALICE_PASSWORD: &str = "Wonder-land-42";

fn directory() -> MockLdapServerBuilder {
    MockLdapServer::builder()
        .entry(DirectoryEntry::new(BASE).attribute("objectClass", ["domain"]))
        .entry(DirectoryEntry::new(SERVICE_DN).password(SERVICE_PASSWORD))
        .entry(DirectoryEntry::new(PEOPLE).attribute("ou", ["people"]))
        .entry(
            DirectoryEntry::new(ALICE_DN)
                .attribute("objectClass", ["inetOrgPerson"])
                .attribute("uid", ["alice"])
                .attribute("cn", ["Alice Liddell"])
                .attribute("mail", ["alice@example.org"])
                .attribute("memberOf", ["cn=staff,ou=groups,dc=example,dc=org"])
                .password(ALICE_PASSWORD),
        )
        .entry(
            DirectoryEntry::new("uid=bob,ou=people,dc=example,dc=org")
                .attribute("uid", ["bob"])
                .attribute("cn", ["Bob"])
                .password("bob-pw"),
        )
        .entry(
            DirectoryEntry::new("uid=dup,ou=people,dc=example,dc=org")
                .attribute("uid", ["twin"])
                .password("x"),
        )
        .entry(
            DirectoryEntry::new("uid=dup2,ou=people,dc=example,dc=org")
                .attribute("uid", ["twin"])
                .password("x"),
        )
        .entry(
            DirectoryEntry::new("cn=staff,ou=groups,dc=example,dc=org")
                .attribute("cn", ["staff"])
                .attribute("member", [ALICE_DN]),
        )
        .entry(
            DirectoryEntry::new("cn=admins,ou=groups,dc=example,dc=org")
                .attribute("cn", ["admins"])
                .attribute("member", [ALICE_DN, "uid=bob,ou=people,dc=example,dc=org"]),
        )
}

fn client_for(server: &MockLdapServer) -> LdapClientBuilder {
    LdapClient::builder("localhost")
        .port(server.port())
        .tls_options(server.tls_options())
        .timeouts(LdapTimeouts::uniform(Duration::from_secs(5)))
}

fn ldap_error(err: &NetError) -> Option<&LdapError> {
    err.as_ldap()
}

fn alice() -> Result<LdapCredentials, NetError> {
    LdapCredentials::simple(ALICE_DN, ALICE_PASSWORD)
}

fn authenticator(server: &MockLdapServer) -> Result<LdapAuthenticator, NetError> {
    LdapAuthenticator::builder(client_for(server).build()?, PEOPLE)
        .service_account(LdapCredentials::simple(SERVICE_DN, SERVICE_PASSWORD)?)
        .attributes(["cn", "mail", "memberOf"])
        .group_search(GroupSearch::new(
            "ou=groups,dc=example,dc=org",
            "(member={dn})",
        ))
        .build()
}

#[tokio::test]
async fn start_tls_bind_and_search() -> TestResult {
    let server = directory().start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    assert!(connection.is_tls());
    connection.bind(&alice()?).await?;
    assert_eq!(server.start_tls_count(), 1);

    let request = SearchRequest::new(PEOPLE, Filter::parse("(&(objectClass=*)(cn=*li*))")?)
        .scope(SearchScope::OneLevel)
        .attributes(["cn", "mail"])
        .size_limit(10)
        .time_limit(Duration::from_millis(1500));
    let result = connection.search(&request).await?;
    assert_eq!(result.entries().len(), 1);
    let entry = &result.entries()[0];
    assert_eq!(entry.dn(), ALICE_DN);
    assert_eq!(entry.first_str("CN"), Some("Alice Liddell"));
    assert_eq!(entry.first_str("mail"), Some("alice@example.org"));
    assert!(
        entry.attribute("uid").is_none(),
        "only the selected attributes"
    );
    assert!(entry.attribute("userPassword").is_none());

    let searches = server.searches();
    assert_eq!(searches[0].filter(), "(&(objectClass=*)(cn=*li*))");
    assert_eq!(searches[0].size_limit(), 10);
    assert!(searches[0].tls());

    // Base scope.
    let base = connection
        .search(
            &SearchRequest::new(ALICE_DN, Filter::present("objectClass")).scope(SearchScope::Base),
        )
        .await?;
    assert_eq!(base.entries().len(), 1);
    connection.unbind().await?;

    let binds = server.binds();
    assert_eq!(binds.len(), 1);
    assert!(binds[0].tls() && binds[0].password_supplied());
    assert_eq!(binds[0].result_code(), 0);
    assert!(server.errors().is_empty(), "{:?}", server.errors());
    Ok(())
}

#[tokio::test]
async fn ldaps_mode() -> TestResult {
    let server = directory().ldaps().start()?;
    let mut connection = client_for(&server)
        .tls_mode(LdapTlsMode::Ldaps)
        .build()?
        .connect()
        .await?;
    assert!(connection.is_tls());
    connection.bind(&alice()?).await?;
    assert_eq!(server.start_tls_count(), 0);
    connection.unbind().await?;
    Ok(())
}

#[tokio::test]
async fn untrusted_certificate_is_rejected() -> TestResult {
    let server = directory().start()?;
    let other = TestPki::generate()?;
    let err = client_for(&server)
        .tls_options(other.tls_options())
        .build()?
        .connect()
        .await
        .err()
        .ok_or("must fail")?;
    assert!(
        matches!(
            err,
            NetError::Transport {
                kind: legalis_net::TransportKind::Tls,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(server.binds().is_empty());
    Ok(())
}

#[tokio::test]
async fn empty_password_is_refused_before_anything_is_sent() -> TestResult {
    let server = directory().start()?;
    let err = LdapCredentials::simple(ALICE_DN, "")
        .err()
        .ok_or("refused")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::EmptyPassword));
    let err = LdapCredentials::simple("", "x").err().ok_or("refused")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::EmptyBindDn));

    let err = authenticator(&server)?
        .authenticate("alice", "")
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::EmptyPassword));
    assert_eq!(server.connections(), 0, "no connection was even opened");

    // Why it matters: the server itself would accept an unauthenticated
    // bind (DN, empty password) as a success. Send one by hand.
    let plain = directory().start()?;
    let mut tcp = std::net::TcpStream::connect(plain.addr())?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    // BindRequest v3, name "uid=alice", simple "".
    let name = b"uid=alice";
    let mut bind = vec![
        0x60,
        (3 + 2 + name.len() + 2) as u8,
        0x02,
        0x01,
        0x03,
        0x04,
        name.len() as u8,
    ];
    bind.extend_from_slice(name);
    bind.extend_from_slice(&[0x80, 0x00]);
    let mut message = vec![0x30, (3 + bind.len()) as u8, 0x02, 0x01, 0x01];
    message.extend_from_slice(&bind);
    tcp.write_all(&message)?;
    let mut reply = [0_u8; 14];
    tcp.read_exact(&mut reply)?;
    // 30 0c 02 01 01 61 07 0a 01 00 (success) 04 00 04 00
    assert_eq!(&reply[5..10], &[0x61, 0x07, 0x0a, 0x01, 0x00]);
    assert!(!plain.binds()[0].password_supplied());
    Ok(())
}

#[tokio::test]
async fn cleartext_binds_need_explicit_permission() -> TestResult {
    let server = directory().start()?;
    let plain = client_for(&server).tls_mode(LdapTlsMode::Plaintext);
    let mut connection = plain.clone().build()?.connect().await?;
    assert!(!connection.is_tls());
    let err = connection.bind(&alice()?).await.err().ok_or("refused")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::CleartextBindRefused));
    assert!(server.binds().is_empty());
    // The refusal does not poison the connection: searching still works.
    let found = connection
        .search(&SearchRequest::new(BASE, Filter::equality("uid", "bob")))
        .await?;
    assert_eq!(found.entries().len(), 1);

    let mut allowed = plain.allow_cleartext_bind(true).build()?.connect().await?;
    allowed.bind(&alice()?).await?;
    assert!(!server.binds()[0].tls());

    // A server that requires TLS for binds answers confidentialityRequired.
    let strict = directory().require_tls_for_bind(true).start()?;
    let mut connection = client_for(&strict)
        .tls_mode(LdapTlsMode::Plaintext)
        .allow_cleartext_bind(true)
        .build()?
        .connect()
        .await?;
    let err = connection.bind(&alice()?).await.err().ok_or("refused")?;
    assert_eq!(
        ldap_error(&err).and_then(LdapError::result_code),
        Some(ResultCode::ConfidentialityRequired)
    );
    Ok(())
}

#[tokio::test]
async fn start_tls_refusal_and_injection() -> TestResult {
    let server = directory().start_tls(false).start()?;
    let err = client_for(&server)
        .build()?
        .connect()
        .await
        .err()
        .ok_or("refused")?;
    assert!(
        matches!(
            ldap_error(&err),
            Some(LdapError::StartTlsUnavailable {
                code: ResultCode::ProtocolError,
                ..
            })
        ),
        "{err:?}"
    );

    let injecting = directory()
        .fault(LdapFault::inject_after_start_tls())
        .start()?;
    let err = client_for(&injecting)
        .build()?
        .connect()
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    assert_eq!(injecting.start_tls_count(), 0, "no handshake happened");
    Ok(())
}

#[tokio::test]
async fn invalid_credentials_never_leak_the_password() -> TestResult {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = directory().start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let wrong = LdapCredentials::simple(ALICE_DN, "not-Wonder-land")?;
    let err = connection.bind(&wrong).await.err().ok_or("rejected")?;
    assert!(ldap_error(&err).is_some_and(LdapError::is_invalid_credentials));
    for text in [err.to_string(), format!("{err:?}"), format!("{wrong:?}")] {
        assert!(!text.contains("not-Wonder-land"), "{text}");
    }
    // The failed bind leaves the connection usable.
    connection.bind(&alice()?).await?;

    let user = authenticator(&server)?
        .authenticate("alice", ALICE_PASSWORD)
        .await?;
    assert_eq!(user.dn(), ALICE_DN);
    let logs = capture.text();
    assert!(logs.contains("LDAP simple bind"), "{logs}");
    for secret in [ALICE_PASSWORD, SERVICE_PASSWORD, "not-Wonder-land"] {
        assert!(!logs.contains(secret), "log leaked a password: {logs}");
    }
    Ok(())
}

#[tokio::test]
async fn authenticate_flow() -> TestResult {
    let server = directory().start()?;
    let auth = authenticator(&server)?;
    let user = auth.authenticate("alice", ALICE_PASSWORD).await?;
    assert_eq!(user.dn(), ALICE_DN);
    assert_eq!(
        user.entry().values_str("memberOf"),
        ["cn=staff,ou=groups,dc=example,dc=org"]
    );
    let mut groups = user.groups().to_vec();
    groups.sort();
    assert_eq!(groups, ["admins", "staff"]);

    // Binds: service, alice, service again (for the group search).
    let binds = server.binds();
    let dns: Vec<&str> = binds.iter().map(|b| b.dn()).collect();
    assert_eq!(dns, [SERVICE_DN, ALICE_DN, SERVICE_DN]);
    assert!(binds.iter().all(|b| b.tls()));
    let searches = server.searches();
    assert_eq!(searches[0].filter(), "(uid=alice)");
    assert_eq!(searches[0].size_limit(), 2);
    assert_eq!(
        searches[1].filter(),
        "(member=uid=alice,ou=people,dc=example,dc=org)"
    );

    let err = auth
        .authenticate("alice", "wrong")
        .await
        .err()
        .ok_or("rejected")?;
    assert!(ldap_error(&err).is_some_and(LdapError::is_invalid_credentials));

    let err = auth
        .authenticate("nobody", "x")
        .await
        .err()
        .ok_or("unknown")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::UserNotFound));

    let err = auth
        .authenticate("twin", "x")
        .await
        .err()
        .ok_or("ambiguous")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::AmbiguousUser));

    let err = auth.authenticate("", "x").await.err().ok_or("empty")?;
    assert!(matches!(err, NetError::InvalidRequest { .. }));
    Ok(())
}

#[tokio::test]
async fn filter_injection_cannot_widen_the_match() -> TestResult {
    let server = directory().start()?;
    let auth = authenticator(&server)?;
    for hostile in ["*", "a*", "alice)(uid=*", "*)(|(uid=*", "alice\0", "\\2a"] {
        let err = auth
            .authenticate(hostile, "x")
            .await
            .err()
            .ok_or("refused")?;
        assert_eq!(
            ldap_error(&err),
            Some(&LdapError::UserNotFound),
            "{hostile:?}"
        );
    }
    let filters: Vec<String> = server
        .searches()
        .iter()
        .map(|s| s.filter().to_string())
        .collect();
    assert_eq!(filters[0], r"(uid=\2a)");
    assert_eq!(filters[2], r"(uid=alice\29\28uid=\2a)");
    // Only service binds happened; no user was ever bound.
    assert!(server.binds().iter().all(|b| b.dn() == SERVICE_DN));
    Ok(())
}

#[tokio::test]
async fn service_account_failure_is_distinct() -> TestResult {
    let server = directory().start()?;
    let auth = LdapAuthenticator::builder(client_for(&server).build()?, PEOPLE)
        .service_account(LdapCredentials::simple(SERVICE_DN, "stale")?)
        .build()?;
    let err = auth
        .authenticate("alice", ALICE_PASSWORD)
        .await
        .err()
        .ok_or("fails")?;
    let ldap = ldap_error(&err).ok_or("ldap error")?;
    assert!(matches!(
        ldap,
        LdapError::ServiceBindFailed {
            code: ResultCode::InvalidCredentials,
            ..
        }
    ));
    assert!(!ldap.is_invalid_credentials(), "not a user login failure");
    Ok(())
}

#[tokio::test]
async fn scripted_result_codes() -> TestResult {
    // invalidCredentials for everyone.
    let server = directory()
        .fault(LdapFault::invalid_credentials())
        .start()?;
    let err = authenticator(&server)?
        .authenticate("alice", ALICE_PASSWORD)
        .await
        .err()
        .ok_or("rejected")?;
    assert!(matches!(
        ldap_error(&err),
        Some(LdapError::ServiceBindFailed {
            code: ResultCode::InvalidCredentials,
            ..
        })
    ));

    // Size limit: a search over many entries.
    let server = directory().fault(LdapFault::size_limit(1)).start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("size limit")?;
    assert_eq!(
        ldap_error(&err).and_then(LdapError::result_code),
        Some(ResultCode::SizeLimitExceeded)
    );
    // The user search asks for at most two entries: one match fits.
    let without_groups = LdapAuthenticator::builder(client_for(&server).build()?, PEOPLE)
        .service_account(LdapCredentials::simple(SERVICE_DN, SERVICE_PASSWORD)?)
        .build()?;
    let user = without_groups.authenticate("alice", ALICE_PASSWORD).await;
    assert!(
        user.is_ok(),
        "exactly one match fits a limit of 1: {user:?}"
    );
    // Two matches cut off by the server's limit: ambiguous, never "the first".
    let err = without_groups
        .authenticate("twin", "x")
        .await
        .err()
        .ok_or("ambiguous")?;
    assert_eq!(ldap_error(&err), Some(&LdapError::AmbiguousUser));

    // Busy server.
    let server = directory()
        .fault(LdapFault::result(LdapRequestKind::Search, 51, "busy"))
        .start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("busy")?;
    let code = ldap_error(&err)
        .and_then(LdapError::result_code)
        .ok_or("code")?;
    assert_eq!(code, ResultCode::Busy);
    assert!(code.is_transient());

    // Missing base.
    let server = directory().start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection
        .search(&SearchRequest::new("dc=nowhere", Filter::present("uid")))
        .await
        .err()
        .ok_or("no such object")?;
    assert_eq!(
        ldap_error(&err).and_then(LdapError::result_code),
        Some(ResultCode::NoSuchObject)
    );
    // Server results do not poison the connection.
    connection.bind(&alice()?).await?;
    Ok(())
}

#[tokio::test]
async fn referrals_are_reported_not_followed() -> TestResult {
    let server = directory()
        .fault(LdapFault::referral(
            LdapRequestKind::Search,
            ["ldap://other.example/dc=example,dc=org"],
        ))
        .start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("referral")?;
    match ldap_error(&err) {
        Some(LdapError::Referral { uris, .. }) => {
            assert_eq!(
                uris,
                &["ldap://other.example/dc=example,dc=org".to_string()]
            );
        }
        other => return Err(format!("expected a referral, got {other:?}").into()),
    }
    assert_eq!(server.connections(), 1, "nothing else was contacted");
    Ok(())
}

#[tokio::test]
async fn protocol_errors_and_disconnects_poison_the_connection() -> TestResult {
    let server = directory()
        .fault(LdapFault::protocol_error(LdapRequestKind::Search))
        .start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("malformed")?;
    assert!(
        matches!(
            err,
            NetError::Protocol { .. } | NetError::Ldap(_) | NetError::Transport { .. }
        ),
        "{err:?}"
    );
    let again = connection.bind(&alice()?).await.err().ok_or("poisoned")?;
    assert!(matches!(again, NetError::Protocol { .. }), "{again:?}");

    let server = directory()
        .fault(LdapFault::disconnect(LdapRequestKind::Bind))
        .start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection.bind(&alice()?).await.err().ok_or("dropped")?;
    assert!(matches!(err, NetError::Transport { .. }), "{err:?}");

    let server = directory()
        .fault(LdapFault::notice_of_disconnection(LdapRequestKind::Bind))
        .start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let err = connection.bind(&alice()?).await.err().ok_or("notice")?;
    assert!(
        matches!(
            ldap_error(&err),
            Some(LdapError::Disconnected {
                code: ResultCode::Unavailable,
                ..
            })
        ),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn stalls_hit_the_deadline() -> TestResult {
    let server = directory()
        .fault(LdapFault::stall(
            LdapRequestKind::Search,
            Duration::from_secs(5),
        ))
        .start()?;
    let mut connection = client_for(&server)
        .timeouts(
            LdapTimeouts::uniform(Duration::from_secs(5)).operation(Duration::from_millis(200)),
        )
        .build()?
        .connect()
        .await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("timeout")?;
    assert!(err.is_timeout(), "{err:?}");

    let stalled_tls = directory()
        .fault(LdapFault::stall(
            LdapRequestKind::StartTls,
            Duration::from_secs(5),
        ))
        .start()?;
    let err = client_for(&stalled_tls)
        .timeouts(LdapTimeouts::uniform(Duration::from_millis(200)))
        .build()?
        .connect()
        .await
        .err()
        .ok_or("timeout")?;
    assert!(err.is_timeout(), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn client_limits_bound_the_result() -> TestResult {
    let server = directory().start()?;
    let mut connection = client_for(&server)
        .max_entries(2)
        .build()?
        .connect()
        .await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("objectClass")))
        .await;
    assert!(err.is_ok(), "two entries have objectClass: {err:?}");
    let mut connection = client_for(&server)
        .max_entries(2)
        .build()?
        .connect()
        .await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("too many")?;
    assert!(
        matches!(
            ldap_error(&err),
            Some(LdapError::ResultTooLarge {
                what: "entries",
                limit: 2,
                ..
            })
        ),
        "{err:?}"
    );

    let mut small = client_for(&server)
        .max_message_size(40)
        .build()?
        .connect()
        .await?;
    let err = small
        .search(
            &SearchRequest::new(ALICE_DN, Filter::present("objectClass")).scope(SearchScope::Base),
        )
        .await
        .err()
        .ok_or("message too large")?;
    assert!(matches!(
        ldap_error(&err),
        Some(LdapError::ResultTooLarge { what: "bytes", .. })
    ));
    Ok(())
}

#[tokio::test]
async fn search_result_references_are_bounded() -> TestResult {
    // A flood of references hits the reference limit ...
    let server = directory().fault(LdapFault::references(50, 64)).start()?;
    let mut connection = client_for(&server)
        .max_references(10)
        .build()?
        .connect()
        .await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("too many references")?;
    assert!(
        matches!(
            ldap_error(&err),
            Some(LdapError::ResultTooLarge {
                what: "references",
                limit: 10,
                ..
            })
        ),
        "{err:?}"
    );

    // ... and large references hit the byte limit of the whole search,
    // even though each message is far below the message limit.
    let server = directory().fault(LdapFault::references(40, 4096)).start()?;
    let mut connection = client_for(&server)
        .max_result_bytes(64 * 1024)
        .build()?
        .connect()
        .await?;
    let err = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await
        .err()
        .ok_or("too many bytes")?;
    assert!(
        matches!(
            ldap_error(&err),
            Some(LdapError::ResultTooLarge {
                what: "result bytes",
                limit: 65_536,
                ..
            })
        ),
        "{err:?}"
    );

    // Within the limits the references are reported.
    let server = directory().fault(LdapFault::references(3, 64)).start()?;
    let mut connection = client_for(&server).build()?.connect().await?;
    let result = connection
        .search(&SearchRequest::new(BASE, Filter::present("uid")))
        .await?;
    assert_eq!(result.references().len(), 3);
    Ok(())
}

#[test]
fn configuration_errors_are_typed() -> TestResult {
    let err = LdapClient::builder("  ")
        .build()
        .err()
        .ok_or("empty host")?;
    assert!(err.is_not_configured());
    for bad in [
        "http://ldap.example.org",
        "ldap://user:pw@ldap.example.org",
        "ldap://ldap.example.org/dc=example?cn",
        "ldap://",
    ] {
        let err = LdapClient::from_url(bad).err().ok_or("invalid")?;
        assert!(matches!(err, NetError::InvalidUrl { .. }), "{bad}: {err:?}");
        assert!(!err.to_string().contains(":pw@"), "{err}");
    }
    let client = LdapClient::from_url("ldap://ldap.example.org:1389")?.build()?;
    assert!(format!("{client:?}").contains("ldap://ldap.example.org:1389"));

    let client = LdapClient::builder("localhost").build()?;
    let err = LdapAuthenticator::builder(client.clone(), "")
        .build()
        .err()
        .ok_or("no base")?;
    assert!(err.is_not_configured());
    let err = LdapAuthenticator::builder(client.clone(), BASE)
        .user_filter("(uid=alice)")
        .build()
        .err()
        .ok_or("no placeholder")?;
    assert!(matches!(
        ldap_error(&err),
        Some(LdapError::InvalidFilter { .. })
    ));
    let err = LdapAuthenticator::builder(client, BASE)
        .user_filter("(uid={user}")
        .build()
        .err()
        .ok_or("unbalanced")?;
    assert!(matches!(
        ldap_error(&err),
        Some(LdapError::InvalidFilter { .. })
    ));
    Ok(())
}

#[derive(Clone, Default)]
struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        String::from_utf8_lossy(
            &self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into_owned()
    }
}

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}
