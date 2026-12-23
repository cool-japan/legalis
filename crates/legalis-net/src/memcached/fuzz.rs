//! Mutated-valid property tests of the memcached reply readers: `get` /
//! `gets` replies (`VALUE` blocks until `END`), single reply lines and
//! error lines. Every truncation, bit flip and number edit (flags, lengths
//! and CAS values at and beyond their limits) of valid replies, random
//! structural mutations and arbitrary bytes return values or a typed
//! error, never panic, and never yield more values than keys requested.

use proptest::prelude::*;

use super::protocol::{error_line, read_values, reply_line};

const KEYS: [&str; 2] = ["k", "other"];

fn samples() -> Vec<Vec<u8>> {
    [
        &b"VALUE k 7 5 9\r\na\r\nb\0\r\nVALUE other 4294967295 0 18446744073709551615\r\n\r\nEND\r\n"[..],
        b"VALUE k 0 3\r\n\xc3\xa9!\r\nEND\r\n",
        b"END\r\n",
        b"SERVER_ERROR out of memory storing object\r\n",
        b"CLIENT_ERROR unauthenticated\r\n",
        b"STORED\r\n",
        b"18446744073709551615\r\n",
    ]
    .iter()
    .map(|s| s.to_vec())
    .collect()
}

fn read(data: &[u8]) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    runtime.block_on(async {
        for cas in [false, true] {
            let mut input = data;
            if let Ok(items) = read_values(&mut input, "t", &KEYS, 64, cas).await {
                assert!(items.len() <= KEYS.len());
                assert!(items.iter().all(|(_, item)| item.value.len() <= 64));
            }
        }
        let mut input = data;
        while let Ok(line) = reply_line(&mut input, "t").await {
            let _ = error_line(&line);
        }
    });
}

#[test]
fn every_mutation_of_valid_replies_returns() {
    for sample in samples() {
        for cut in crate::fuzz_support::every_truncation(&sample) {
            read(cut);
        }
        for flipped in crate::fuzz_support::every_bit_flip(&sample) {
            read(&flipped);
        }
        for edited in crate::fuzz_support::every_field_edit(&sample, true) {
            read(&edited);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn structurally_mutated_replies_never_panic(
        data in crate::fuzz_support::one_mutated_text(samples()),
    ) {
        read(&data);
    }

    #[test]
    fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..400)) {
        read(&data);
    }
}
