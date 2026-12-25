//! One-time leaves are used once: across clones, restarts, processes and
//! failed writes.

use super::*;
use crate::error::ServiceError;
use proptest::prelude::*;

const SEED: [u8; 32] = [7u8; 32];

/// The record of the height-1 key of seed 07..07 with leaf 1 consumed, from
/// a Python model of the tree and the record format (hashlib, hmac).
const PYTHON_RECORD: &str = "4c474c530101ebd4755b0fab1d51ae5a16a944ee7fd2076e131dcda98bfa43164385a103344f0000000102e6c170975428ac89b6614eb531f16f5ba52913deaddde5eb5c1113d24bd97930";

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

#[test]
fn the_record_matches_an_independent_computation() {
    let store = MemoryLeafStateStore::new();
    let mut signer = MerkleSigner::create(SEED, 1, store.clone()).expect("create");
    signer.sign(1, b"m").expect("sign");
    assert_eq!(
        store.record().map(|r| to_hex(&r)).as_deref(),
        Some(PYTHON_RECORD)
    );
}

#[test]
fn a_reopened_signer_refuses_consumed_leaves() {
    let dir = dir();
    let path = dir.path().join("key.state");
    let mut signer = MerkleSigner::create(SEED, 2, FileLeafStateStore::new(&path)).expect("create");
    assert!(signer.is_durable());
    let public = signer.public_key();
    let first = signer.sign(2, b"one").expect("sign");
    assert!(merkle_verify(b"one", &first, &public));
    drop(signer);

    let mut reopened = MerkleSigner::open(SEED, 2, FileLeafStateStore::new(&path)).expect("open");
    assert_eq!(reopened.public_key(), public);
    assert!(reopened.is_used(2));
    assert_eq!(reopened.remaining(), 3);
    assert!(reopened.sign(2, b"two").is_err());
    // The other leaves still work, lowest first, until none is left.
    let indexes: Vec<u32> = (0..3)
        .map(|_| reopened.sign_next(b"next").expect("sign").index)
        .collect();
    assert_eq!(indexes, vec![0, 1, 3]);
    assert_eq!(reopened.next_unused(), None);
    assert!(reopened.sign_next(b"none left").is_err());
    assert!(!dir.path().join("key.state.tmp").exists());
}

#[test]
fn a_record_is_never_started_over_or_assumed() {
    let dir = dir();
    let path = dir.path().join("key.state");
    let missing = MerkleSigner::open(SEED, 2, FileLeafStateStore::new(&path))
        .expect_err("no record is not an unused key");
    assert!(missing.is_not_configured(), "{missing}");
    drop(MerkleSigner::create(SEED, 2, FileLeafStateStore::new(&path)).expect("create"));
    let again = MerkleSigner::create(SEED, 2, FileLeafStateStore::new(&path))
        .expect_err("would forget the consumed leaves");
    assert!(matches!(again, ServiceError::Refused(_)), "{again}");
}

#[test]
fn two_signers_cannot_use_one_record_at_once() {
    let dir = dir();
    let path = dir.path().join("key.state");
    let first = MerkleSigner::create(SEED, 1, FileLeafStateStore::new(&path)).expect("create");
    let second = MerkleSigner::open(SEED, 1, FileLeafStateStore::new(&path));
    assert!(matches!(second, Err(ServiceError::Persistence(_))));
    drop(first);
    assert!(MerkleSigner::open(SEED, 1, FileLeafStateStore::new(&path)).is_ok());
}

#[test]
fn clones_share_the_consumed_leaves() {
    let mut a = StatuteSigner::from_seed(SEED, 1).expect("signer");
    let mut b = a.clone();
    a.merkle_signer_mut().sign(0, b"one").expect("sign");
    assert!(b.merkle_signer_mut().sign(0, b"two").is_err());
    b.merkle_signer_mut().sign(1, b"two").expect("sign");
    assert_eq!(a.remaining(), 0);
}

#[test]
fn concurrent_clones_never_share_a_leaf() {
    let signer = MerkleSigner::from_seed(SEED, 4).expect("signer");
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let mut signer = signer.clone();
            std::thread::spawn(move || {
                (0..4)
                    .map(|_| signer.sign_next(b"m").expect("sign").index)
                    .collect::<Vec<u32>>()
            })
        })
        .collect();
    let mut all: Vec<u32> = handles
        .into_iter()
        .flat_map(|h| h.join().expect("thread"))
        .collect();
    all.sort_unstable();
    assert_eq!(all, (0..16).collect::<Vec<u32>>());
}

#[test]
fn no_signature_is_released_when_the_record_cannot_be_written() {
    let store = MemoryLeafStateStore::new();
    let mut signer = MerkleSigner::create(SEED, 2, store.clone()).expect("create");
    store.fail_writes(true);
    let err = signer.sign(0, b"one").expect_err("not recorded");
    assert!(err.to_string().contains("persistence failed"), "{err}");
    store.fail_writes(false);
    // Whether the write reached the disk is unknown, so leaf 0 is given up.
    assert!(signer.sign(0, b"two").is_err());
    assert_eq!(signer.sign_next(b"two").expect("sign").index, 1);
}

#[test]
fn signers_on_a_shared_store_see_each_others_leaves() {
    let store = MemoryLeafStateStore::new();
    let mut a = MerkleSigner::create(SEED, 2, store.clone()).expect("create");
    let mut b = MerkleSigner::open(SEED, 2, store).expect("open");
    a.sign(0, b"one").expect("sign");
    assert!(b.sign(0, b"two").is_err());
}

#[test]
fn foreign_and_damaged_records_are_refused() {
    let store = MemoryLeafStateStore::new();
    drop(MerkleSigner::create(SEED, 2, store.clone()).expect("create"));
    let genuine = store.record().expect("record");
    for (seed, height) in [([8u8; 32], 2), (SEED, 3)] {
        assert!(matches!(
            MerkleSigner::open(seed, height, store.clone()),
            Err(ServiceError::Integrity(_))
        ));
    }
    for damaged in [Vec::new(), genuine[..genuine.len() - 1].to_vec(), {
        let mut r = genuine.clone();
        r.push(0);
        r
    }] {
        store.set_record(Some(damaged));
        assert!(matches!(
            MerkleSigner::open(SEED, 2, store.clone()),
            Err(ServiceError::Integrity(_))
        ));
    }
}

#[test]
fn debug_output_hides_the_secrets() {
    let signer = MerkleSigner::from_seed([0xA5; 32], 1).expect("signer");
    let pair = LamportKeyPair::from_seed([0xA5; 32]);
    let facade = QuantumSafeRegistry::new([0xA5; 32], 1).expect("facade");
    for text in [
        format!("{signer:?}"),
        format!("{pair:?}"),
        format!("{facade:?}"),
    ] {
        assert!(text.contains("<redacted>"), "{text}");
        assert!(!text.contains("165, 165"), "{text}");
    }
}

#[test]
fn a_weakened_envelope_does_not_meet_the_verifiers_policy() {
    let statute = legalis_core::Statute::new(
        "act-1",
        "An Act",
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "grant"),
    );
    let entry = StatuteEntry::new(statute, "JP");
    let mut facade = QuantumSafeRegistry::new(SEED, 1).expect("facade");
    let both = HybridPolicy::RequireBoth;
    let genuine = facade.sign_entry_hybrid(0, &entry, both).expect("sign");
    let verdict = facade
        .verify_hybrid_with_policy(&genuine, &entry, both)
        .expect("verify");
    assert!(verdict.accepted);

    // The classical layer is broken and the envelope says that is enough.
    let mut weakened = genuine;
    weakened.policy = HybridPolicy::RequireEither;
    facade.set_classical_key([0x22; 32]);
    let verdict = facade
        .verify_hybrid_with_policy(&weakened, &entry, both)
        .expect("verify");
    assert!(verdict.quantum_ok && !verdict.classical_ok && !verdict.accepted);
}

#[test]
fn a_public_key_of_absurd_height_is_refused_without_panicking() {
    let mut signer = MerkleSigner::from_seed(SEED, 1).expect("signer");
    let mut signature = signer.sign(0, b"m").expect("sign");
    let mut key = signer.public_key();
    signature.height = 200;
    key.height = 200;
    signature.auth_path = vec![to_hex(&[0; 32]); 200];
    assert!(!merkle_verify(b"m", &signature, &key));
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + Clone>() {}
    check::<MerkleSigner>();
    check::<StatuteSigner>();
    check::<QuantumSafeRegistry>();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Any change to a genuine record is refused, without a panic.
    #[test]
    fn mutated_records_are_refused(
        flips in proptest::collection::vec((any::<prop::sample::Index>(), 1u8..=255), 1..4),
        cut in any::<Option<prop::sample::Index>>(),
        extra in proptest::collection::vec(any::<u8>(), 0..4),
    ) {
        let root = [3u8; 32];
        let used = std::collections::BTreeSet::from([0u32, 5, 7]);
        let genuine = leaf_state::encode(&SEED, 3, &root, &used).expect("encode");
        prop_assert_eq!(leaf_state::decode(&SEED, 3, &root, &genuine).ok(), Some(used));
        let mut record = genuine.clone();
        for (at, mask) in flips {
            let at = at.index(record.len());
            record[at] ^= mask;
        }
        if let Some(cut) = cut {
            record.truncate(cut.index(record.len() + 1));
        }
        record.extend_from_slice(&extra);
        prop_assume!(record != genuine);
        prop_assert!(leaf_state::decode(&SEED, 3, &root, &record).is_err());
    }
}
