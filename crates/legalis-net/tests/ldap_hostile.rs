//! The LDAP client against a hostile server (a bare TCP listener on port
//! 0, plain text). The BindResponse and the search results are cut short,
//! bit-flipped, given absurd lengths, or withheld. Every session runs on
//! its own task and is joined, so a panic is caught; each ends within its
//! deadline; and each uses its own connection.

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::ldap::{
    Filter, LdapClient, LdapCredentials, LdapTimeouts, LdapTlsMode, SearchRequest,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPERATION: Duration = Duration::from_millis(400);
const CEILING: Duration = Duration::from_secs(8);

/// BindResponse, message 1, success.
const BIND_OK: &[u8] = &[
    0x30, 0x0c, 0x02, 0x01, 0x01, 0x61, 0x07, 0x0a, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00,
];

/// SearchResultEntry `uid=a,dc=x` with `uid: a`, then SearchResultDone,
/// both message 2.
fn search_answer() -> Vec<u8> {
    let mut out = vec![0x30, 0x1f, 0x02, 0x01, 0x02, 0x64, 0x1a, 0x04, 0x0a];
    out.extend_from_slice(b"uid=a,dc=x");
    out.extend_from_slice(&[0x30, 0x0c, 0x30, 0x0a, 0x04, 0x03]);
    out.extend_from_slice(b"uid");
    out.extend_from_slice(&[0x31, 0x03, 0x04, 0x01, b'a']);
    out.extend_from_slice(&[
        0x30, 0x0c, 0x02, 0x01, 0x02, 0x65, 0x07, 0x0a, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00,
    ]);
    out
}

/// Bind and search on its own task, within [`CEILING`]; the number of
/// entries found.
async fn session(peer: &HostilePeer) -> Result<Result<usize, NetError>, String> {
    let client = LdapClient::builder("127.0.0.1")
        .port(peer.port())
        .tls_mode(LdapTlsMode::Plaintext)
        .allow_cleartext_bind(true)
        .timeouts(LdapTimeouts::new().connect(OPERATION).operation(OPERATION))
        .build()
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let task = tokio::spawn(async move {
        let mut connection = client.connect().await?;
        connection
            .bind(&LdapCredentials::simple("cn=svc,dc=x", "pw")?)
            .await?;
        let found = connection
            .search(&SearchRequest::new("dc=x", Filter::present("uid")))
            .await?;
        Ok(found.entries().len())
    });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the session did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the session took too long".to_string());
    }
    Ok(joined)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_unmodified_answers_work() -> TestResult {
    let peer = HostilePeer::start(vec![vec![
        Step::after_read(Act::Send(BIND_OK.to_vec())),
        Step::after_read(Act::Send(search_answer())),
    ]])?;
    assert_eq!(session(&peer).await??, 1);
    Ok(())
}

/// Every truncation and bit flip of the BindResponse and of the search
/// answer, plus absurd BER lengths and silence: a typed error or a
/// result, within the deadline; cuts and silence always fail.
#[tokio::test(flavor = "multi_thread")]
async fn mutated_answers_never_panic_or_hang() -> TestResult {
    let search = search_answer();
    let mut scripts: Vec<(Vec<Step>, bool)> = Vec::new();
    for cut in truncations(BIND_OK, 16) {
        scripts.push((vec![Step::after_read(Act::SendThenClose(cut))], true));
    }
    for flipped in bit_flips(BIND_OK, 112) {
        scripts.push((
            vec![
                Step::after_read(Act::Send(flipped)),
                Step::after_read(Act::Send(search.clone())),
            ],
            false,
        ));
    }
    for cut in truncations(&search, 48) {
        scripts.push((
            vec![
                Step::after_read(Act::Send(BIND_OK.to_vec())),
                Step::after_read(Act::SendThenClose(cut)),
            ],
            true,
        ));
    }
    for flipped in bit_flips(&search, 128) {
        scripts.push((
            vec![
                Step::after_read(Act::Send(BIND_OK.to_vec())),
                Step::after_read(Act::Send(flipped)),
            ],
            false,
        ));
    }
    for hostile in [
        // A definite length of 2^63 - 1; an indefinite length; a length
        // of length 0x84 with 4 bytes of 0xFF.
        &[0x30, 0x88, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        &[0x30, 0x80, 0x02, 0x01, 0x01, 0x00, 0x00],
        &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
        // A response to a message id that was never sent.
        &[
            0x30, 0x0c, 0x02, 0x01, 0x07, 0x61, 0x07, 0x0a, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00,
        ],
        // A negative message id.
        &[
            0x30, 0x0c, 0x02, 0x01, 0xff, 0x61, 0x07, 0x0a, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00,
        ],
    ] {
        scripts.push((vec![Step::after_read(Act::Send(hostile.to_vec()))], true));
    }
    scripts.push((vec![Step::after_read(Act::Silent)], true));
    scripts.push((
        vec![
            Step::after_read(Act::Send(BIND_OK.to_vec())),
            Step::after_read(Act::Silent),
        ],
        true,
    ));
    for (script, must_fail) in scripts {
        let peer = HostilePeer::start(vec![script.clone()])?;
        let outcome = session(&peer).await?;
        if must_fail {
            assert!(outcome.is_err(), "{script:?} gave {outcome:?}");
        }
        assert_eq!(peer.accepted(), 1);
    }
    Ok(())
}

/// After a malformed search answer the connection is poisoned: a second
/// search on it fails at once with a protocol error, and nothing more is
/// written to the server on that connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_answer_poisons_the_connection() -> TestResult {
    let peer = HostilePeer::start(vec![vec![
        Step::after_read(Act::Send(BIND_OK.to_vec())),
        // A SearchResultDone whose result code is not an ENUMERATED.
        Step::after_read(Act::Send(vec![
            0x30, 0x0c, 0x02, 0x01, 0x02, 0x65, 0x07, 0x02, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00,
        ])),
        Step::after_read(Act::Silent),
    ]])?;
    let client = LdapClient::builder("127.0.0.1")
        .port(peer.port())
        .tls_mode(LdapTlsMode::Plaintext)
        .allow_cleartext_bind(true)
        .timeouts(LdapTimeouts::new().connect(OPERATION).operation(OPERATION))
        .build()?;
    let task = tokio::spawn(async move {
        let mut connection = client.connect().await?;
        connection
            .bind(&LdapCredentials::simple("cn=svc,dc=x", "pw")?)
            .await?;
        let request = SearchRequest::new("dc=x", Filter::present("uid"));
        let first = connection.search(&request).await.map(|_| ());
        let started = Instant::now();
        let second = connection.search(&request).await.map(|_| ());
        Ok::<_, NetError>((first, second, started.elapsed()))
    });
    let (first, second, second_took) = tokio::time::timeout(CEILING, task).await???;
    assert!(first.is_err(), "the malformed answer was accepted");
    let second = second
        .err()
        .ok_or("the poisoned connection was used again")?;
    assert!(second.to_string().contains("cannot be reused"), "{second}");
    assert!(
        second_took < OPERATION,
        "the second search waited on the wire"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(peer.accepted(), 1);
    let received = peer.received();
    let messages = count_messages(received.first().map_or(&[][..], Vec::as_slice));
    // The bind and the first search, nothing after.
    assert_eq!(messages, Some(2), "{received:?}");
    Ok(())
}

/// The number of complete BER messages in `bytes` (definite lengths only),
/// or `None` when they do not frame exactly.
fn count_messages(mut bytes: &[u8]) -> Option<usize> {
    let mut count = 0;
    while !bytes.is_empty() {
        let first = *bytes.get(1)?;
        let (header, len) = if first < 0x80 {
            (2, usize::from(first))
        } else {
            let n = usize::from(first & 0x7f);
            let len = bytes
                .get(2..2 + n)?
                .iter()
                .fold(0_usize, |acc, b| (acc << 8) | usize::from(*b));
            (2 + n, len)
        };
        bytes = bytes.get(header + len..)?;
        count += 1;
    }
    Some(count)
}
