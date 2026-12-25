//! Tests of the extended key-store surface: classical keys, raw signing,
//! RSA-OAEP unwrap, data keys, envelope encryption, rotation, the v2 key
//! file format and compatibility with stores written by 0.1.7's first
//! release of the format (version 1 files in `tests/data/keystore_v1`).

use std::path::Path;
use std::time::Duration;

use proptest::prelude::*;

use super::*;
use crate::aead::AeadAlgorithm;
use crate::classical::{
    ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalSignature,
};
use crate::kdf::Argon2idParams;
use crate::sign::primitives::ed25519_verify;
use crate::sign::{PublicKeyId, Signature, SignatureAlgorithm};

const PASS: &[u8] = b"correct horse battery staple";

fn options() -> SoftwareKeyStoreOptions {
    SoftwareKeyStoreOptions::new()
        .argon2_params(Argon2idParams::minimum())
        .lock_timeout(Duration::from_secs(20))
}

fn copy_v1_store(to: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/keystore_v1");
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        std::fs::copy(entry.path(), &target).unwrap();
        // A git checkout gives 0644 whatever mode the fixture had; the
        // store's own files are 0600.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

fn manifest(name: &str) -> String {
    include_str!("../../tests/data/keystore_v1.manifest.txt")
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name} ")))
        .unwrap()
        .to_owned()
}

fn id(name: &str) -> PublicKeyId {
    manifest(name).parse().unwrap()
}

fn file_version(dir: &Path, id: &PublicKeyId) -> u8 {
    std::fs::read(dir.join(format!("{id}.lgkey"))).unwrap()[4]
}

#[test]
fn version_1_store_still_opens_and_works() {
    let dir = tempfile::tempdir().unwrap();
    copy_v1_store(dir.path());
    let store = SoftwareKeyStore::open(dir.path(), PASS, options()).unwrap();
    let infos = store.list().unwrap();
    assert_eq!(infos.len(), 4);
    assert!(infos.iter().all(|i| i.predecessor().is_none()));
    // The signature recorded when the fixture was made verifies, and the
    // key still signs.
    let ed = id("ed25519");
    let sig: Signature = manifest("signature").parse().unwrap();
    let public = store.public_key(&ed).unwrap();
    let public = public.as_signing().unwrap();
    assert_eq!(public.to_string(), manifest("public"));
    public
        .verify("legalis/test/v1-store/v1", b"fixture", &sig)
        .unwrap();
    let again = store
        .sign(&ed, "legalis/test/v1-store/v1", b"again")
        .unwrap();
    public
        .verify("legalis/test/v1-store/v1", b"again", &again)
        .unwrap();
    // The retired key refuses to sign; the hybrid and KEM keys work.
    assert_eq!(
        store.key_info(&id("retired")).unwrap().status(),
        KeyStatus::Retired
    );
    assert!(
        store
            .sign(&id("retired"), "legalis/x/v1", b"m")
            .unwrap_err()
            .is_key_unusable()
    );
    store.sign(&id("hybrid"), "legalis/x/v1", b"m").unwrap();
    let recipient = store
        .public_key(&id("kem"))
        .unwrap()
        .as_encryption()
        .cloned()
        .unwrap();
    let boxed = crate::kem::seal(&recipient, b"p", b"").unwrap();
    let decap = BackendDecapsulator::new(&store, id("kem")).unwrap();
    assert_eq!(crate::kem::open(&decap, &boxed, b"").unwrap(), b"p");
    // New features write version 2 files next to the untouched version 1
    // files; retiring a plain key keeps it at version 1.
    let data = store
        .generate(KeySpec::DataKey(AeadAlgorithm::default()))
        .unwrap();
    assert_eq!(file_version(dir.path(), &data.key_id()), 2);
    store.retire(&ed).unwrap();
    assert_eq!(file_version(dir.path(), &ed), 1);
    assert_eq!(file_version(dir.path(), &id("hybrid")), 1);
    // A wrong passphrase is still refused.
    assert!(
        SoftwareKeyStore::open(dir.path(), b"wrong", options())
            .unwrap_err()
            .is_verification_failure()
    );
}

/// Behaviour both backends share.
fn exercise_extensions(store: &dyn KeyBackend) {
    // ---- data keys: seal / open, envelope encryption
    let dk = store
        .generate(KeySpec::DataKey(AeadAlgorithm::Aes256Gcm))
        .unwrap();
    let dk_id = dk.key_id();
    assert!(dk.public_key().as_data_key().is_some());
    let sealed = store.seal(&dk_id, b"secret", b"record-1").unwrap();
    assert_eq!(&sealed[..4], b"LGAE");
    assert_eq!(
        store.open(&dk_id, &sealed, b"record-1").unwrap().expose(),
        b"secret"
    );
    assert!(
        store
            .open(&dk_id, &sealed, b"record-2")
            .unwrap_err()
            .is_verification_failure()
    );
    let generated = store.generate_data_key(&dk_id, b"bucket/a").unwrap();
    let unwrapped = store
        .decrypt_data_key(&dk_id, generated.wrapped(), b"bucket/a")
        .unwrap();
    assert_eq!(unwrapped.expose_secret(), generated.key().expose_secret());
    assert!(
        store
            .decrypt_data_key(&dk_id, generated.wrapped(), b"bucket/b")
            .is_err()
    );
    // Domain separation: a sealed record is not a wrapped data key.
    let sealed32 = store.seal(&dk_id, &[7u8; 32], b"bucket/a").unwrap();
    assert!(
        store
            .decrypt_data_key(&dk_id, &sealed32, b"bucket/a")
            .is_err()
    );
    // A data key cannot sign; a signing key cannot seal.
    assert!(
        store
            .sign(&dk_id, "legalis/x/v1", b"m")
            .unwrap_err()
            .is_key_unusable()
    );
    let ed = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap();
    assert!(
        store
            .seal(&ed.key_id(), b"x", b"")
            .unwrap_err()
            .is_key_unusable()
    );

    // ---- rotation keeps the old version for decryption
    let rotated = store.rotate(&dk_id).unwrap();
    assert_eq!(rotated.predecessor(), Some(dk_id));
    assert_eq!(store.key_info(&dk_id).unwrap().status(), KeyStatus::Retired);
    assert_eq!(
        store.open(&dk_id, &sealed, b"record-1").unwrap().expose(),
        b"secret"
    );
    store
        .decrypt_data_key(&dk_id, generated.wrapped(), b"bucket/a")
        .unwrap();
    assert!(store.seal(&dk_id, b"x", b"").unwrap_err().is_key_unusable());
    assert!(
        store
            .generate_data_key(&dk_id, b"")
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(store.rotate(&dk_id).unwrap_err().is_key_unusable());
    let new_sealed = store.seal(&rotated.key_id(), b"new", b"").unwrap();
    assert!(store.open(&dk_id, &new_sealed, b"").is_err());
    let listed = store.list().unwrap();
    assert!(listed.iter().any(|i| i.predecessor() == Some(dk_id)));

    // ---- signing-key rotation: old signatures still verify
    let old_sig = store.sign(&ed.key_id(), "legalis/x/v1", b"m").unwrap();
    let next = store.rotate(&ed.key_id()).unwrap();
    assert_eq!(
        next.public_key().as_signing().unwrap().algorithm(),
        SignatureAlgorithm::Ed25519
    );
    let old_pk = store.public_key(&ed.key_id()).unwrap();
    old_pk
        .as_signing()
        .unwrap()
        .verify("legalis/x/v1", b"m", &old_sig)
        .unwrap();
    assert!(
        store
            .sign(&ed.key_id(), "legalis/x/v1", b"m")
            .unwrap_err()
            .is_key_unusable()
    );

    // ---- raw signatures with crate keys
    let ed2 = store
        .generate(KeySpec::Signing(SignatureAlgorithm::Ed25519))
        .unwrap();
    let raw = store
        .sign_raw(
            &ed2.key_id(),
            RawSignatureScheme::Ed25519,
            RawSignInput::Message(b"jws input"),
        )
        .unwrap();
    let pk = store.public_key(&ed2.key_id()).unwrap();
    ed25519_verify(pk.as_signing().unwrap().material(), b"jws input", &raw).unwrap();
    assert!(
        store
            .sign_raw(
                &ed2.key_id(),
                RawSignatureScheme::Ed25519,
                RawSignInput::Digest(&[0; 32])
            )
            .unwrap_err()
            .is_unsupported()
    );
    let ml = store
        .generate(KeySpec::Signing(SignatureAlgorithm::MlDsa65))
        .unwrap();
    let raw = store
        .sign_raw(
            &ml.key_id(),
            RawSignatureScheme::MlDsa,
            RawSignInput::Message(b"plain"),
        )
        .unwrap();
    let pk = store.public_key(&ml.key_id()).unwrap();
    crate::sign::primitives::mldsa_verify(
        crate::sign::MlDsaLevel::L65,
        pk.as_signing().unwrap().material(),
        b"plain",
        b"",
        &raw,
    )
    .unwrap();
    let hybrid = store.generate(KeySpec::signing()).unwrap();
    assert!(
        store
            .sign_raw(
                &hybrid.key_id(),
                RawSignatureScheme::MlDsa,
                RawSignInput::Message(b"m")
            )
            .unwrap_err()
            .is_unsupported()
    );

    // ---- classical keys
    let ec =
        ClassicalPrivateKey::from_pkcs8_pem(include_str!("../../tests/data/test_ec_p256.pk8.pem"))
            .unwrap();
    let ec_info = store.import_classical_key(ec).unwrap();
    let ec_pub = store
        .public_key(&ec_info.key_id())
        .unwrap()
        .as_classical()
        .cloned()
        .unwrap();
    let alg = ClassicalAlgorithm::EcdsaP256Sha256;
    let raw = store
        .sign_raw(
            &ec_info.key_id(),
            RawSignatureScheme::Classical(alg),
            RawSignInput::Message(b"tbs"),
        )
        .unwrap();
    ec_pub
        .verify(
            alg,
            b"tbs",
            &ClassicalSignature::from_ecdsa_fixed(alg, &raw).unwrap(),
        )
        .unwrap();
    let digest = crate::hash::sha256(b"tbs").into_bytes();
    let raw = store
        .sign_raw(
            &ec_info.key_id(),
            RawSignatureScheme::Classical(alg),
            RawSignInput::Digest(&digest),
        )
        .unwrap();
    ec_pub
        .verify(
            alg,
            b"tbs",
            &ClassicalSignature::from_ecdsa_fixed(alg, &raw).unwrap(),
        )
        .unwrap();
    assert!(
        store
            .sign(&ec_info.key_id(), "legalis/x/v1", b"m")
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        store
            .rsa_oaep_unwrap(&ec_info.key_id(), &[0; 256])
            .unwrap_err()
            .is_key_unusable()
    );
    let ec_next = store.rotate(&ec_info.key_id()).unwrap();
    assert_eq!(ec_next.predecessor(), Some(ec_info.key_id()));
    assert!(
        store
            .sign_raw(
                &ec_info.key_id(),
                RawSignatureScheme::Classical(alg),
                RawSignInput::Message(b"m")
            )
            .unwrap_err()
            .is_key_unusable()
    );

    let rsa =
        ClassicalPrivateKey::from_pkcs8_pem(include_str!("../../tests/data/test_rsa_2048.pk8.pem"))
            .unwrap();
    let rsa_info = store.import_classical_key(rsa).unwrap();
    let rsa_pub = rsa_info.public_key().as_classical().cloned().unwrap();
    let ct = rsa_pub.rsa_oaep_encrypt(b"kms-wrapped key").unwrap();
    assert_eq!(
        store
            .rsa_oaep_unwrap(&rsa_info.key_id(), &ct)
            .unwrap()
            .expose(),
        b"kms-wrapped key"
    );
    assert!(store.supports_rsa_oaep_labels());
    assert!(store.can_rsa_oaep_unwrap(&rsa_info.key_id()).unwrap());
    assert!(!store.can_rsa_oaep_unwrap(&ec_info.key_id()).unwrap());
    let labelled = rsa_pub
        .rsa_oaep_encrypt_with_label(b"labelled", b"case 7")
        .unwrap();
    assert_eq!(
        store
            .rsa_oaep_unwrap_with_label(&rsa_info.key_id(), &labelled, b"case 7")
            .unwrap()
            .expose(),
        b"labelled"
    );
    assert!(
        store
            .rsa_oaep_unwrap(&rsa_info.key_id(), &labelled)
            .unwrap_err()
            .is_verification_failure()
    );
    store.retire(&rsa_info.key_id()).unwrap();
    assert_eq!(
        store
            .rsa_oaep_unwrap(&rsa_info.key_id(), &ct)
            .unwrap()
            .expose(),
        b"kms-wrapped key"
    );
    let rsa_alg = ClassicalAlgorithm::RsaPssSha256;
    assert!(
        store
            .sign_raw(
                &rsa_info.key_id(),
                RawSignatureScheme::Classical(rsa_alg),
                RawSignInput::Message(b"m")
            )
            .unwrap_err()
            .is_key_unusable()
    );
    // A generated classical key.
    let generated_ec = store
        .generate(KeySpec::Classical(ClassicalKeySpec::EcP384))
        .unwrap();
    assert!(generated_ec.public_key().as_classical().is_some());
    assert!(!format!("{:?}", store.list().unwrap()).contains("BEGIN"));
}

#[test]
fn memory_store_extensions() {
    exercise_extensions(&MemoryKeyStore::new());
}

#[test]
fn software_store_extensions_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), PASS, options()).unwrap();
    exercise_extensions(&store);
    let before = store.list().unwrap();
    drop(store);
    let reopened = SoftwareKeyStore::open(dir.path(), PASS, options()).unwrap();
    assert_eq!(reopened.list().unwrap(), before);
}

#[test]
fn predecessor_and_kind_are_authenticated() {
    let dir = tempfile::tempdir().unwrap();
    let store = SoftwareKeyStore::open(dir.path(), PASS, options()).unwrap();
    let first = store
        .generate(KeySpec::DataKey(AeadAlgorithm::default()))
        .unwrap();
    let second = store.rotate(&first.key_id()).unwrap();
    let path = dir.path().join(format!("{}.lgkey", second.key_id()));
    let original = std::fs::read(&path).unwrap();
    assert_eq!(original[4], 2);
    assert_eq!(original[7] & 0x02, 0x02);
    // Flip one bit of the predecessor id (offset 48).
    let mut edited = original.clone();
    edited[48] ^= 1;
    std::fs::write(&path, &edited).unwrap();
    assert!(
        store
            .key_info(&second.key_id())
            .unwrap_err()
            .is_verification_failure()
    );
    // Clearing the predecessor flag shifts the layout: refused too.
    let mut edited = original.clone();
    edited[7] &= !0x02;
    std::fs::write(&path, &edited).unwrap();
    assert!(store.key_info(&second.key_id()).is_err());
    // A v1 header cannot carry a v2 kind.
    let mut edited = original;
    edited[4] = 1;
    std::fs::write(&path, &edited).unwrap();
    assert!(store.key_info(&second.key_id()).unwrap_err().is_malformed());
}

/// A backend that implements only the required methods gets typed
/// `Unsupported` errors from every extension.
#[test]
fn default_methods_are_typed_unsupported() {
    struct Minimal;
    impl KeyBackend for Minimal {
        fn backend_name(&self) -> &str {
            "minimal"
        }
        fn generate(&self, _: KeySpec) -> crate::Result<KeyInfo> {
            Err(crate::CryptoError::NotConfigured {
                what: "minimal".into(),
            })
        }
        fn import_signing_key(&self, _: crate::sign::SigningKey) -> crate::Result<KeyInfo> {
            Err(crate::CryptoError::Unsupported {
                what: "minimal".into(),
            })
        }
        fn import_encryption_key(
            &self,
            _: crate::kem::RecipientSecretKey,
        ) -> crate::Result<KeyInfo> {
            Err(crate::CryptoError::Unsupported {
                what: "minimal".into(),
            })
        }
        fn key_info(&self, id: &PublicKeyId) -> crate::Result<KeyInfo> {
            Err(crate::CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })
        }
        fn list(&self) -> crate::Result<Vec<KeyInfo>> {
            Ok(Vec::new())
        }
        fn sign(&self, id: &PublicKeyId, _: &str, _: &[u8]) -> crate::Result<Signature> {
            Err(crate::CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })
        }
        fn decapsulate(
            &self,
            id: &PublicKeyId,
            _: &crate::kem::KemCiphertext,
        ) -> crate::Result<crate::kem::KemSharedSecret> {
            Err(crate::CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })
        }
        fn retire(&self, id: &PublicKeyId) -> crate::Result<()> {
            Err(crate::CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })
        }
    }
    let b = Minimal;
    let id = PublicKeyId::from_bytes([1; 32]);
    let key = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP256).unwrap();
    assert!(b.import_classical_key(key).unwrap_err().is_unsupported());
    assert!(
        b.sign_raw(
            &id,
            RawSignatureScheme::Ed25519,
            RawSignInput::Message(b"m")
        )
        .unwrap_err()
        .is_unsupported()
    );
    assert!(b.rsa_oaep_unwrap(&id, b"c").unwrap_err().is_unsupported());
    assert!(!b.supports_rsa_oaep_labels());
    assert!(!b.can_rsa_oaep_unwrap(&id).unwrap());
    assert!(
        b.rsa_oaep_unwrap_with_label(&id, b"c", b"label")
            .unwrap_err()
            .is_unsupported()
    );
    assert!(b.seal(&id, b"p", b"").unwrap_err().is_unsupported());
    assert!(b.open(&id, b"p", b"").unwrap_err().is_unsupported());
    assert!(b.generate_data_key(&id, b"").unwrap_err().is_unsupported());
    assert!(
        b.decrypt_data_key(&id, b"w", b"")
            .unwrap_err()
            .is_unsupported()
    );
    assert!(b.rotate(&id).unwrap_err().is_unsupported());
}

proptest! {
    #[test]
    fn descriptor_and_key_file_parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = DataKeyDescriptor::from_bytes(&bytes);
        let _ = super::wrapped::WrappedKey::parse(&bytes);
        let mut v2 = b"LGWK\x02".to_vec();
        v2.extend_from_slice(&bytes);
        let _ = super::wrapped::WrappedKey::parse(&v2);
    }
}
