//! Mutated-valid property tests of the SMTP reply parser and the EHLO
//! capability parser: every truncation, bit flip and number edit of every
//! sample reply, and random structural mutations (CR / LF / NUL /
//! multi-byte UTF-8 inserted, lines duplicated or dropped), return a reply
//! or a typed error, never panic, and never read past what they were
//! given.

use proptest::prelude::*;

use super::reply::{EnhancedCode, read_reply};
use super::session::Capabilities;

fn samples() -> Vec<Vec<u8>> {
    [
        &b"220 mx.example ESMTP ready\r\n"[..],
        b"250-mx.example greets you\r\n250-SIZE 1000000\r\n250-8BITMIME\r\n250-AUTH PLAIN LOGIN\r\n250-AUTH=PLAIN\r\n250-STARTTLS\r\n250 SMTPUTF8\r\n",
        b"451-4.3.0 try\r\n451 4.3.0 later\r\n",
        b"550 5.1.1 <nobody@example.org>: no such user \xc3\xa9\r\n",
        b"334 VXNlcm5hbWU6\r\n",
        b"250\r\n",
    ]
    .iter()
    .map(|s| s.to_vec())
    .collect()
}

/// Read every reply in `data` the way a session does; parse the EHLO
/// capabilities of each.
fn parse_all(data: &[u8]) {
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    let Ok(runtime) = runtime else {
        return;
    };
    runtime.block_on(async {
        let mut rest = data;
        for _ in 0..64 {
            let before = rest.len();
            match read_reply(&mut rest, "smtp://fuzz").await {
                Ok(reply) => {
                    let _ = Capabilities::parse(&reply);
                    let _ = reply.to_string();
                    let _ = reply.enhanced_code();
                    assert!(rest.len() < before, "a reply consumed nothing");
                }
                Err(_) => break,
            }
        }
    });
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = text.parse::<EnhancedCode>();
    }
}

#[test]
fn every_truncation_flip_and_number_edit_returns() {
    for sample in samples() {
        parse_all(&sample);
        for cut in crate::fuzz_support::every_truncation(&sample) {
            parse_all(cut);
        }
        for flipped in crate::fuzz_support::every_bit_flip(&sample) {
            parse_all(&flipped);
        }
        for edited in crate::fuzz_support::every_field_edit(&sample, true) {
            parse_all(&edited);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn structurally_mutated_replies_never_panic(
        data in crate::fuzz_support::one_mutated_text(samples()),
    ) {
        parse_all(&data);
    }

    #[test]
    fn mutated_conversations_never_panic(
        data in crate::fuzz_support::mutated_text(samples().concat()),
    ) {
        parse_all(&data);
    }

    #[test]
    fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..400)) {
        parse_all(&data);
    }
}
