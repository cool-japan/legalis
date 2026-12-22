//! Behaviour shared by both backends, plus file-format, permission,
//! corruption and locking tests of the software store.

use std::sync::Arc;
use std::time::Duration;

use super::fsutil::lock_dir;
use super::*;
use crate::kdf::Argon2idParams;
use crate::kem::{KemAlgorithm, RecipientSecretKey, open, seal};
use crate::sign::{SignatureAlgorithm, Signer, SigningKey};

const CTX: &str = "legalis/test/keystore/v1";

fn options() -> SoftwareKeyStoreOptions {
    SoftwareKeyStoreOptions::new()
        .argon2_params(Argon2idParams::minimum())
        .lock_timeout(Duration::from_secs(20))
}

/// The contract every backend must meet.
fn exercise_backend(store: &dyn KeyBackend) {
    let s = store.generate(KeySpec::signing()).unwrap();
    let e = store
        .generate(KeySpec::Encryption(KemAlgorithm::X25519MlKem768))
        .unwrap();
    let s_ed = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap();
    assert_eq!(s.status(), KeyStatus::Active);

    // Sign and verify through the trait and the adapter.
    let sig = store.sign(&s.key_id(), CTX, b"m").unwrap();
    let pk = store.public_key(&s.key_id()).unwrap();
    pk.as_signing().unwrap().verify(CTX, b"m", &sig).unwrap();
    let signer = BackendSigner::new(store, s_ed.key_id()).unwrap();
    let sig2 = signer.sign(CTX, b"n").unwrap();
    signer
        .public_key()
        .unwrap()
        .verify(CTX, b"n", &sig2)
        .unwrap();

    // Encrypt to the stored key and open through the adapter.
    let recipient = e.public_key().as_encryption().unwrap().clone();
    let sealed = seal(&recipient, b"payload", b"ad").unwrap();
    let dec = BackendDecapsulator::new(store, e.key_id()).unwrap();
    assert_eq!(open(&dec, &sealed, b"ad").unwrap(), b"payload");

    // Kind mismatches are typed.
    assert!(
        store
            .sign(&e.key_id(), CTX, b"m")
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        BackendSigner::new(store, e.key_id())
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        BackendDecapsulator::new(store, s.key_id())
            .unwrap_err()
            .is_key_unusable()
    );

    // Listing.
    let mut ids: Vec<_> = [s.key_id(), e.key_id(), s_ed.key_id()].into();
    ids.sort();
    let listed: Vec<_> = store.list().unwrap().iter().map(KeyInfo::key_id).collect();
    assert_eq!(listed, ids);

    // Retirement: no new signatures; decryption and public export continue.
    store.retire(&s.key_id()).unwrap();
    store.retire(&s.key_id()).unwrap();
    assert!(
        store
            .sign(&s.key_id(), CTX, b"m")
            .unwrap_err()
            .is_key_unusable()
    );
    assert_eq!(
        store.key_info(&s.key_id()).unwrap().status(),
        KeyStatus::Retired
    );
    store.public_key(&s.key_id()).unwrap();
    store.retire(&e.key_id()).unwrap();
    assert_eq!(open(&dec, &sealed, b"ad").unwrap(), b"payload");

    // Unknown ids.
    let unknown = SigningKey::generate(SignatureAlgorithm::Ed25519)
        .unwrap()
        .key_id();
    assert!(
        store
            .sign(&unknown, CTX, b"m")
            .unwrap_err()
            .is_key_not_found()
    );
    assert!(store.retire(&unknown).unwrap_err().is_key_not_found());
    assert!(store.key_info(&unknown).unwrap_err().is_key_not_found());

    // Import is idempotent.
    let imported = SigningKey::generate(SignatureAlgorithm::Ed25519).unwrap();
    let id = imported.key_id();
    let public = imported.public_key().clone();
    store.import_signing_key(imported).unwrap();
    let sig = store.sign(&id, CTX, b"x").unwrap();
    public.verify(CTX, b"x", &sig).unwrap();
    let rk = RecipientSecretKey::generate(KemAlgorithm::X25519).unwrap();
    let rid = rk.key_id();
    store.import_encryption_key(rk).unwrap();
    assert_eq!(store.key_info(&rid).unwrap().key_id(), rid);
}

#[test]
fn memory_backend_meets_the_contract() {
    exercise_backend(&MemoryKeyStore::new());
}

#[test]
fn software_backend_meets_the_contract_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"pass phrase", options()).unwrap();
    exercise_backend(&store);
    let ids: Vec<_> = store.list().unwrap().iter().map(KeyInfo::key_id).collect();
    drop(store);

    let reopened = SoftwareKeyStore::open(dir.path(), b"pass phrase", options()).unwrap();
    let again: Vec<_> = reopened
        .list()
        .unwrap()
        .iter()
        .map(KeyInfo::key_id)
        .collect();
    assert_eq!(ids, again);
    // Statuses persisted.
    let retired = reopened
        .list()
        .unwrap()
        .into_iter()
        .filter(|i| i.status() == KeyStatus::Retired)
        .count();
    assert_eq!(retired, 2);
}

#[test]
fn wrong_passphrase_is_a_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"right", options()).unwrap();
    let id = store.generate(KeySpec::signing()).unwrap().key_id();
    drop(store);
    let err = SoftwareKeyStore::open(dir.path(), b"wrong", options()).unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
    assert!(
        SoftwareKeyStore::open(dir.path(), b"", options())
            .unwrap_err()
            .is_malformed()
    );
    // The right passphrase still works.
    let store = SoftwareKeyStore::open(dir.path(), b"right", options()).unwrap();
    store.sign(&id, CTX, b"m").unwrap();
}

#[test]
fn file_format_header_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
    let info = store.generate(KeySpec::signing()).unwrap();
    let path = dir.path().join(format!("{}.lgkey", info.key_id()));
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..4], b"LGWK");
    assert_eq!(bytes[4], 1);
    assert_eq!(bytes[5], 0x01);
    assert_eq!(bytes[6], SignatureAlgorithm::Ed25519MlDsa65.id());
    assert_eq!(bytes[7], 0);
    assert_eq!(&bytes[16..48], info.key_id().as_bytes());
    let spec_len = usize::from(u16::from_be_bytes([bytes[48], bytes[49]]));
    let spec = std::str::from_utf8(&bytes[50..50 + spec_len]).unwrap();
    assert!(
        spec.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{spec}"
    );
    // The private seed never appears in clear.
    let seed = [0x5a; 32];
    let known = SigningKey::from_ed25519_seed(&seed).unwrap();
    let kid = store.import_signing_key(known).unwrap().key_id();
    let file = std::fs::read(dir.path().join(format!("{kid}.lgkey"))).unwrap();
    assert!(!file.windows(32).any(|w| w == seed));
    // No temporary files are left behind.
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| n == ".lock" || n == PASSPHRASE_CHECK_FILE || n.ends_with(".lgkey")),
        "{names:?}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let sub = dir.path().join("nested");
        let _s = SoftwareKeyStore::open(&sub, b"pw", options()).unwrap();
        let dmode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
        assert_eq!(dmode, 0o700);
    }
}

#[test]
fn corrupted_files_are_typed_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
    let id = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap()
        .key_id();
    let path = dir.path().join(format!("{id}.lgkey"));
    let good = std::fs::read(&path).unwrap();

    let mut cases: Vec<(Vec<u8>, &str)> = Vec::new();
    let mut c = good.clone();
    let last = c.len() - 1;
    c[last] ^= 1; // tag
    cases.push((c, "verification"));
    let mut c = good.clone();
    c[7] = 0x01; // retired flag flipped without the passphrase
    cases.push((c, "verification"));
    let mut c = good.clone();
    c[0] = b'X';
    cases.push((c, "malformed"));
    cases.push((good[..60].to_vec(), "malformed"));
    let mut c = good.clone();
    c[20] ^= 1; // key id
    cases.push((c, "malformed"));
    let mut c = good.clone();
    c[4] = 9;
    cases.push((c, "unsupported"));

    for (bytes, expected) in cases {
        std::fs::write(&path, &bytes).unwrap();
        let err = store.sign(&id, CTX, b"m").unwrap_err();
        let ok = match expected {
            "verification" => err.is_verification_failure(),
            "malformed" => err.is_malformed(),
            _ => err.is_unsupported(),
        };
        assert!(ok, "expected {expected}, got {err}");
    }
    std::fs::write(&path, &good).unwrap();
    store.sign(&id, CTX, b"m").unwrap();
    // A file under a name that is not its key id.
    let other = dir.path().join(format!("{}.lgkey", "0".repeat(64)));
    std::fs::write(&other, &good).unwrap();
    assert!(store.list().unwrap_err().is_malformed());
}

#[test]
fn writer_lock_times_out_and_serialises_writers() {
    let dir = tempfile::tempdir().unwrap();
    let short = options().lock_timeout(Duration::from_millis(150));
    let store = SoftwareKeyStore::open(dir.path(), b"pw", short).unwrap();
    {
        let _held = lock_dir(dir.path(), Duration::from_secs(1)).unwrap();
        let err = store
            .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
            .unwrap_err();
        assert!(
            matches!(err, crate::CryptoError::Io { kind, .. } if kind == std::io::ErrorKind::TimedOut),
            "{err}"
        );
    }
    // Lock released: writes proceed. Concurrent writers from several
    // threads (each with its own handle, as separate processes would have)
    // all succeed and every key is readable afterwards.
    let store = Arc::new(SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap());
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let s = Arc::clone(&store);
            std::thread::spawn(move || {
                s.generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
                    .map(|i| i.key_id())
            })
        })
        .collect();
    let mut ids = Vec::new();
    for h in handles {
        ids.push(h.join().unwrap().unwrap());
    }
    for id in &ids {
        store.sign(id, CTX, b"m").unwrap();
    }
    assert_eq!(store.list().unwrap().len(), 4);
}

/// An existing directory that other users can read or enter is tightened to
/// 0700 when the store opens it.
#[cfg(unix)]
#[test]
fn existing_directory_is_tightened_to_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("keys");
    std::fs::create_dir(&sub).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = SoftwareKeyStore::open(&sub, b"pw", options()).unwrap();
    let mode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    store.generate(KeySpec::signing()).unwrap();
    // An already private directory is left as it is.
    let _again = SoftwareKeyStore::open(&sub, b"pw", options()).unwrap();
    let mode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    // A path that exists but is not a directory is a typed error.
    let file = dir.path().join("plain");
    std::fs::write(&file, b"x").unwrap();
    assert!(
        SoftwareKeyStore::open(&file, b"pw", options())
            .unwrap_err()
            .is_io()
    );
}

#[test]
fn an_empty_store_cannot_be_opened_under_two_passphrases() {
    let dir = tempfile::tempdir().unwrap();
    // Initialising an empty directory records the passphrase at once.
    let first = SoftwareKeyStore::open(dir.path(), b"first", options()).unwrap();
    let err = SoftwareKeyStore::open(dir.path(), b"second", options()).unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
    drop(first);
    // Nothing was written by the refused open, and the first passphrase
    // still opens the store.
    let reopened = SoftwareKeyStore::open(dir.path(), b"first", options()).unwrap();
    assert!(reopened.list().unwrap().is_empty());
    assert!(dir.path().join(PASSPHRASE_CHECK_FILE).exists());
}

#[test]
fn key_metadata_is_authenticated_before_it_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
    let id = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap()
        .key_id();
    let path = dir.path().join(format!("{id}.lgkey"));
    let good = std::fs::read(&path).unwrap();
    assert_eq!(store.key_info(&id).unwrap().status(), KeyStatus::Active);

    // Retired flag set without the passphrase.
    let mut c = good.clone();
    c[7] = 0x01;
    std::fs::write(&path, &c).unwrap();
    assert!(store.key_info(&id).unwrap_err().is_verification_failure());
    assert!(store.list().unwrap_err().is_verification_failure());
    // Creation time rewritten.
    let mut c = good.clone();
    c[15] ^= 0x01;
    std::fs::write(&path, &c).unwrap();
    assert!(store.key_info(&id).unwrap_err().is_verification_failure());
    // Restored: reported again.
    std::fs::write(&path, &good).unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn a_store_without_a_check_record_is_migrated_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
    let id = store.generate(KeySpec::signing()).unwrap().key_id();
    drop(store);
    // A store written before the check record existed.
    std::fs::remove_file(dir.path().join(PASSPHRASE_CHECK_FILE)).unwrap();
    // A wrong passphrase is checked against a key and creates nothing.
    assert!(
        SoftwareKeyStore::open(dir.path(), b"wrong", options())
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(!dir.path().join(PASSPHRASE_CHECK_FILE).exists());
    // The right one creates the record.
    let store = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
    assert!(dir.path().join(PASSPHRASE_CHECK_FILE).exists());
    store.sign(&id, CTX, b"m").unwrap();
    drop(store);
    assert!(
        SoftwareKeyStore::open(dir.path(), b"wrong", options())
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn a_damaged_check_record_is_a_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    drop(SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap());
    let path = dir.path().join(PASSPHRASE_CHECK_FILE);
    let good = std::fs::read(&path).unwrap();
    assert_eq!(&good[..4], b"LGKC");
    let mut cases: Vec<(Vec<u8>, &str)> = Vec::new();
    let mut c = good.clone();
    let last = c.len() - 1;
    c[last] ^= 1;
    cases.push((c, "verification"));
    let mut c = good.clone();
    c[0] = b'X';
    cases.push((c, "malformed"));
    cases.push((good[..good.len() - 17].to_vec(), "malformed"));
    let mut c = good.clone();
    c[4] = 2;
    cases.push((c, "unsupported"));
    for (bytes, expected) in cases {
        std::fs::write(&path, &bytes).unwrap();
        let err = SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap_err();
        let ok = match expected {
            "verification" => err.is_verification_failure(),
            "malformed" => err.is_malformed(),
            _ => err.is_unsupported(),
        };
        assert!(ok, "expected {expected}, got {err}");
    }
    std::fs::write(&path, &good).unwrap();
    SoftwareKeyStore::open(dir.path(), b"pw", options()).unwrap();
}

#[test]
fn concurrent_initialisation_admits_one_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let handles: Vec<_> = (0..4u8)
        .map(|i| {
            let path = path.clone();
            std::thread::spawn(move || {
                SoftwareKeyStore::open(&path, &[b'p', i], options()).map(|_| i)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let winners: Vec<u8> = results
        .iter()
        .filter_map(|r| r.as_ref().ok().copied())
        .collect();
    assert_eq!(winners.len(), 1, "{results:?}");
    for r in &results {
        if let Err(e) = r {
            assert!(e.is_verification_failure(), "{e}");
        }
    }
}
