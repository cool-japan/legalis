//! Tests of salted hash commitments and selective disclosure.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use super::*;
use crate::codec::Reader;
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};

const CTX: &str = "legalis/test/commit/v1";
const REC: &str = "legalis/audit/record/v1";

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn issuer() -> (SigningKey, TrustStore) {
    let key = SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([3; 32]),
    )
    .unwrap();
    let mut store = TrustStore::new();
    store
        .insert(key.public_key().clone(), Validity::unbounded())
        .unwrap();
    (key, store)
}

fn record() -> SignedRecord {
    let (key, _) = issuer();
    RecordBuilder::new(REC)
        .unwrap()
        .field("subject", b"alice")
        .unwrap()
        .field("age", b"34")
        .unwrap()
        .field("nationality", b"JP")
        .unwrap()
        .json_field(
            "income",
            &serde_json::json!({"amount": 52000, "currency": "EUR"}),
        )
        .unwrap()
        .build_with(&mut DeterministicRng::from_seed([9; 32]))
        .unwrap()
        .sign(&key)
        .unwrap()
}

// --------------------------------------------------------- hash commitments

#[test]
fn commit_and_open() {
    let (c, o) = commit(CTX, b"secret bid: 1200").unwrap();
    c.verify(CTX, &o).unwrap();
    assert_eq!(o.value(), b"secret bid: 1200");
    // Another context, value or salt does not open it.
    assert!(
        c.verify("legalis/test/other/v1", &o)
            .unwrap_err()
            .is_verification_failure()
    );
    let (_, other) = commit(CTX, b"secret bid: 1300").unwrap();
    assert!(c.verify(CTX, &other).unwrap_err().is_verification_failure());
    // Hiding: equal values give unrelated commitments.
    let (c2, _) = commit(CTX, b"secret bid: 1200").unwrap();
    assert_ne!(c, c2);
    // Text and secret forms round-trip.
    let text = c.to_string();
    assert_eq!(text.len(), 64);
    assert_eq!(text.parse::<Commitment>().unwrap(), c);
    let restored = Opening::from_secret_bytes(o.to_secret_bytes().expose()).unwrap();
    c.verify(CTX, &restored).unwrap();
    assert!(!format!("{o:?}").contains("1200"));
}

#[test]
fn commitment_is_the_documented_transcript() {
    let mut rng = DeterministicRng::from_seed([1; 32]);
    let (c, o) = commit_with(&mut rng, CTX, b"v").unwrap();
    let bytes = o.to_secret_bytes();
    let mut r = Reader::new("t", bytes.expose());
    r.header(&OPENING_MAGIC, COMMIT_FORMAT_VERSION).unwrap();
    let salt: [u8; 32] = r.array().unwrap();
    let mut t = crate::hash::Transcript::new(HASH_COMMITMENT_DOMAIN).unwrap();
    t.append("context", CTX.as_bytes())
        .append("salt", &salt)
        .append("value", b"v");
    assert_eq!(t.finalize_sha256().unwrap().as_bytes(), c.as_bytes());
    // Deterministic generator, deterministic salt.
    let (c2, _) = commit_with(&mut DeterministicRng::from_seed([1; 32]), CTX, b"v").unwrap();
    assert_eq!(c, c2);
}

#[test]
fn bad_inputs_are_typed() {
    assert!(commit("", b"x").unwrap_err().is_malformed());
    assert!("zz".parse::<Commitment>().unwrap_err().is_malformed());
    assert!(
        Opening::from_secret_bytes(b"LGCO\x01")
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        Opening::from_secret_bytes(b"LGCO\x02")
            .unwrap_err()
            .is_unsupported()
    );
}

// ------------------------------------------------------ selective disclosure

#[test]
fn disclose_some_fields_and_verify() {
    let (_, trust) = issuer();
    let rec = record();
    assert_eq!(rec.root().field_count(), 4);
    let d = rec.disclose(&["age", "nationality"]).unwrap();
    let v = d.verify(&trust, now(), REC).unwrap();
    assert_eq!(v.issuer(), issuer().0.key_id());
    assert_eq!(v.field_count(), 4);
    assert_eq!(v.get("age"), Some(&b"34"[..]));
    assert_eq!(v.get("nationality"), Some(&b"JP"[..]));
    // Undisclosed fields are not present, not even by name.
    assert_eq!(v.get("subject"), None);
    let wire = d.to_bytes();
    assert!(!wire.windows(5).any(|w| w == b"alice"));
    assert!(!wire.windows(7).any(|w| w == b"subject"));
    assert!(!wire.windows(6).any(|w| w == b"income"));
    // Text form round trip.
    let parsed: Disclosure = d.to_string().parse().unwrap();
    parsed.verify(&trust, now(), REC).unwrap();
    let json = serde_json::to_string(&d).unwrap();
    let back: Disclosure = serde_json::from_str(&json).unwrap();
    assert_eq!(back.to_bytes(), wire);
    // JSON field values are canonical JSON.
    let d = rec.disclose(&["income"]).unwrap();
    let v = d.verify(&trust, now(), REC).unwrap();
    assert_eq!(
        v.get("income"),
        Some(&br#"{"amount":52000,"currency":"EUR"}"#[..])
    );
    // Disclosing nothing proves only the signed root.
    let none = rec.disclose(&[]).unwrap();
    assert_eq!(none.verify(&trust, now(), REC).unwrap().fields().count(), 0);
}

#[test]
fn a_disclosed_field_cannot_be_relabelled_or_moved() {
    let (_, trust) = issuer();
    let rec = record();
    let d = rec.disclose(&["age"]).unwrap();
    // Rename "age" to "agf" in the encoding: the commitment binds the name.
    let mut bytes = d.to_bytes();
    let pos = bytes.windows(3).position(|w| w == b"age").unwrap();
    bytes[pos + 2] = b'f';
    let err = Disclosure::from_bytes(&bytes)
        .unwrap()
        .verify(&trust, now(), REC)
        .unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
    // Change the value.
    let mut bytes = d.to_bytes();
    let pos = bytes.windows(2).rposition(|w| w == b"34").unwrap();
    bytes[pos] = b'9';
    let err = Disclosure::from_bytes(&bytes)
        .unwrap()
        .verify(&trust, now(), REC)
        .unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
    // A field of one record does not verify under another record's root.
    let (key, _) = issuer();
    let small = RecordBuilder::new(REC)
        .unwrap()
        .field("age", b"34")
        .unwrap()
        .build()
        .unwrap()
        .sign(&key)
        .unwrap();
    // An index outside the other record is a structural error.
    let mixed = Disclosure::assemble_for_tests(small.root().clone(), d.field_proofs().to_vec());
    assert!(mixed.verify(&trust, now(), REC).unwrap_err().is_malformed());
    // Same names and values with fresh salts: a different record.
    let other = RecordBuilder::new(REC)
        .unwrap()
        .field("subject", b"alice")
        .unwrap()
        .field("age", b"34")
        .unwrap()
        .build()
        .unwrap()
        .sign(&key)
        .unwrap();
    let mixed = Disclosure::assemble_for_tests(other.root().clone(), d.field_proofs().to_vec());
    assert!(
        mixed
            .verify(&trust, now(), REC)
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn every_byte_of_a_disclosure_matters() {
    let (_, trust) = issuer();
    let rec = RecordBuilder::new(REC)
        .unwrap()
        .field("a", b"1")
        .unwrap()
        .field("b", b"2")
        .unwrap()
        .field("c", b"3")
        .unwrap()
        .build()
        .unwrap()
        .sign(&SigningKey::from_ed25519_seed(&[3; 32]).unwrap())
        .unwrap();
    let mut trust_ed = TrustStore::new();
    trust_ed
        .insert(
            SigningKey::from_ed25519_seed(&[3; 32])
                .unwrap()
                .public_key()
                .clone(),
            Validity::unbounded(),
        )
        .unwrap();
    let _ = trust;
    let d = rec.disclose(&["b"]).unwrap();
    let bytes = d.to_bytes();
    d.verify(&trust_ed, now(), REC).unwrap();
    for i in 0..bytes.len() {
        let mut m = bytes.clone();
        m[i] ^= 0x01;
        if let Ok(parsed) = Disclosure::from_bytes(&m) {
            assert!(parsed.verify(&trust_ed, now(), REC).is_err(), "byte {i}");
        }
    }
}

#[test]
fn context_signer_and_time_are_checked() {
    let (_, trust) = issuer();
    let d = record().disclose(&["age"]).unwrap();
    assert!(
        d.verify(&trust, now(), "legalis/other/record/v1")
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(
        d.verify(&TrustStore::new(), now(), REC)
            .unwrap_err()
            .is_key_not_found()
    );
    let mut revoked = trust.clone();
    let id = issuer().0.key_id();
    revoked.revoke(&id, now() - Duration::from_secs(1)).unwrap();
    assert!(
        d.verify(&revoked, now(), REC)
            .unwrap_err()
            .is_key_unusable()
    );
    // The signed root alone verifies and reports the issuer.
    assert_eq!(d.root().verify(&trust, now()).unwrap(), id);
}

#[test]
fn record_construction_rules() {
    let b = RecordBuilder::new(REC).unwrap().field("x", b"1").unwrap();
    assert!(b.clone().field("x", b"2").unwrap_err().is_malformed());
    assert!(b.clone().field("", b"2").unwrap_err().is_malformed());
    assert!(
        b.clone()
            .field(&"n".repeat(MAX_FIELD_NAME_LEN + 1), b"2")
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        RecordBuilder::new(REC)
            .unwrap()
            .build()
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        RecordBuilder::new("bad context")
            .unwrap_err()
            .is_malformed()
    );
    let rec = record();
    assert!(rec.disclose(&["nope"]).unwrap_err().is_malformed());
    assert!(rec.disclose(&["age", "age"]).unwrap_err().is_malformed());
    assert_eq!(
        rec.field_names().collect::<Vec<_>>(),
        ["subject", "age", "nationality", "income"]
    );
    // The holder's secret form round-trips and discloses identically.
    let restored =
        SignedRecord::from_secret_bytes(rec.to_secret_bytes().unwrap().expose()).unwrap();
    assert_eq!(restored.root(), rec.root());
    let (_, trust) = issuer();
    restored
        .disclose(&["subject"])
        .unwrap()
        .verify(&trust, now(), REC)
        .unwrap();
    assert!(!format!("{rec:?}").contains("alice"));
}

#[test]
fn duplicate_or_out_of_range_entries_in_a_disclosure_are_refused() {
    let (_, trust) = issuer();
    let rec = record();
    let d = rec.disclose(&["age"]).unwrap();
    let mut twice = d.field_proofs().to_vec();
    twice.extend_from_slice(d.field_proofs());
    let dup = Disclosure::assemble_for_tests(rec.root().clone(), twice);
    let err = Disclosure::from_bytes(&dup.to_bytes()).unwrap_err();
    assert!(err.is_malformed(), "{err}");
    let _ = trust;
}

proptest! {
    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = Disclosure::from_bytes(&bytes);
        let _ = SignedRecordRoot::from_bytes(&bytes);
        let _ = SignedRecord::from_secret_bytes(&bytes);
        let _ = Opening::from_secret_bytes(&bytes);
        for magic in [DISCLOSURE_MAGIC, RECORD_ROOT_MAGIC, SIGNED_RECORD_MAGIC, OPENING_MAGIC] {
            let mut framed = magic.to_vec();
            framed.push(COMMIT_FORMAT_VERSION);
            framed.extend_from_slice(&bytes);
            let _ = Disclosure::from_bytes(&framed);
            let _ = SignedRecordRoot::from_bytes(&framed);
            let _ = SignedRecord::from_secret_bytes(&framed);
            let _ = Opening::from_secret_bytes(&framed);
        }
    }
}
