//! The crate's versioned binary formats (LG**), JWT / JWS, Merkle proofs,
//! hash-chain records and secp256k1 signatures.

use std::sync::LazyLock;

use proptest::prelude::*;

use super::{bytes, config, framed, mutate, mutations, text_of};
use crate::aead::{AeadAlgorithm, Envelope, KeyId, SymmetricKey};
use crate::kem::{KemAlgorithm, KemCiphertext, RecipientPublicKey, RecipientSecretKey, SealedBox};
use crate::sign::{PublicKey, Signature, SignatureAlgorithm, SigningKey};

/// One valid encoding of every format this file covers, built once.
struct Samples {
    envelope: Vec<u8>,
    public_keys: Vec<Vec<u8>>,
    secret_keys: Vec<Vec<u8>>,
    signatures: Vec<Vec<u8>>,
    kem_public: Vec<Vec<u8>>,
    kem_secret: Vec<Vec<u8>>,
    sealed: Vec<u8>,
    share: Vec<u8>,
    jwt: String,
    jwt_key: crate::jwt::VerificationKey,
}

static SAMPLES: LazyLock<Samples> = LazyLock::new(|| {
    let key = SymmetricKey::generate(AeadAlgorithm::default()).expect("aead key");
    let id = KeyId::new("fuzz").expect("key id");
    let envelope = crate::aead::seal(&key, &id, b"plaintext", b"aad")
        .expect("seal")
        .to_bytes();
    let mut public_keys = Vec::new();
    let mut secret_keys = Vec::new();
    let mut signatures = Vec::new();
    for alg in [
        SignatureAlgorithm::Ed25519,
        SignatureAlgorithm::MlDsa65,
        SignatureAlgorithm::Ed25519MlDsa65,
    ] {
        let sk = SigningKey::generate(alg).expect("signing key");
        public_keys.push(sk.public_key().to_bytes());
        secret_keys.push(sk.export_secret().expose().to_vec());
        signatures.push(sk.sign("fuzz", b"message").expect("sign").to_bytes());
    }
    let mut kem_public = Vec::new();
    let mut kem_secret = Vec::new();
    let mut sealed = Vec::new();
    for alg in [
        KemAlgorithm::X25519,
        KemAlgorithm::MlKem768,
        KemAlgorithm::default(),
    ] {
        let sk = RecipientSecretKey::generate(alg).expect("kem key");
        kem_public.push(sk.public_key().to_bytes());
        kem_secret.push(sk.export_secret().expose().to_vec());
        sealed = crate::kem::seal(sk.public_key(), b"sealed", b"aad")
            .expect("seal box")
            .to_bytes();
    }
    let share = crate::sharing::split(b"secret", 2, 3).expect("split")[0]
        .to_secret_bytes()
        .expose()
        .to_vec();
    let signer = crate::jwt::JwtSigner::hs256(&[7u8; 32]).expect("jwt signer");
    let jwt = signer
        .sign(&serde_json::json!({"sub": "fuzz", "exp": 4_102_444_800u64}))
        .expect("jwt");
    let jwt_key = signer.verification_key().expect("jwt key");
    Samples {
        envelope,
        public_keys,
        secret_keys,
        signatures,
        kem_public,
        kem_secret,
        sealed,
        share,
        jwt,
        jwt_key,
    }
});

/// Feeds `input` to every binary parser of the crate.
pub(super) fn parse_all(input: &[u8]) {
    let _ = Envelope::from_bytes(input);
    let _ = PublicKey::from_bytes(input);
    let _ = SigningKey::from_secret_bytes(input);
    let _ = Signature::from_bytes(input);
    let _ = RecipientPublicKey::from_bytes(input);
    let _ = RecipientSecretKey::from_secret_bytes(input);
    for alg in [
        KemAlgorithm::X25519,
        KemAlgorithm::MlKem768,
        KemAlgorithm::default(),
    ] {
        let _ = KemCiphertext::from_bytes(alg, input);
    }
    let _ = SealedBox::from_bytes(input);
    let _ = crate::keystore::DataKeyDescriptor::from_bytes(input);
    crate::keystore::parse_key_files_for_fuzz(input);
    let _ = crate::sharing::Share::from_secret_bytes(input);
    let _ = crate::sharing::FieldShare::from_secret_bytes(input);
    let _ = crate::sign::quorum::QuorumCertificate::from_bytes(input);
    let _ = crate::sign::quorum::QuorumPolicy::from_bytes(input);
    #[cfg(feature = "frost-ed25519")]
    {
        let _ = crate::sign::frost::FrostGroup::from_bytes(input);
        let _ = crate::sign::frost::FrostKeyShare::from_secret_bytes(input);
        let _ = crate::sign::frost::FrostCommitment::from_bytes(input);
        let _ = crate::sign::frost::FrostSignatureShare::from_bytes(input);
    }
    let _ = crate::commit::Disclosure::from_bytes(input);
    let _ = crate::commit::Opening::from_secret_bytes(input);
    let _ = crate::commit::SignedRecordRoot::from_bytes(input);
    let _ = crate::commit::SignedRecord::from_secret_bytes(input);
    let _ = crate::zk::CommittedAttributes::from_bytes(input);
    let _ = crate::zk::Commitment::from_bytes(input);
    let _ = crate::zk::Opening::from_secret_bytes(input);
    let _ = crate::zk::Proof::from_bytes(input);
    let _ = crate::zk::Statement::from_bytes(input);
    let _ = crate::zk::SignedCommitments::from_bytes(input);
    let _ = crate::zk::Credential::from_secret_bytes(input);
    let _ = crate::zk::Presentation::from_bytes(input);
    let _ = crate::zk::sigma::SigmaProof::from_bytes(input);
    let _ = crate::zk::range::RangeProof::from_bytes(input);
    let _ = crate::zk::range::BitRangeProof::from_bytes(input);
    let _ = crate::paillier::PaillierPublicKey::from_bytes(input);
    let _ = crate::paillier::PaillierSecretKey::from_secret_bytes(input);
    let _ = crate::dp::PrivacyAccountant::from_bytes(input);
    let _ = crate::secagg::SessionConfig::from_bytes(input);
    let _ = crate::secagg::AdvertiseKeys::from_bytes(input);
    let _ = crate::secagg::KeyDirectory::from_bytes(input);
    let _ = crate::secagg::ShareEntry::from_bytes(input);
    let _ = crate::secagg::ShareManifest::from_bytes(input);
    let _ = crate::secagg::ShareKeys::from_bytes(input);
    let _ = crate::secagg::ForwardedShares::from_bytes(input);
    let _ = crate::secagg::MaskedInput::from_bytes(input);
    let _ = crate::secagg::ConsistencyRequest::from_bytes(input);
    let _ = crate::secagg::ConsistencySignature::from_bytes(input);
    let _ = crate::secagg::UnmaskRequest::from_bytes(input);
    let _ = crate::secagg::UnmaskResponse::from_bytes(input);
    let _ = PublicKey::from_material_bytes(SignatureAlgorithm::Ed25519, input);
    let _ = PublicKey::from_material_bytes(SignatureAlgorithm::MlDsa65, input);
    if let Ok(arr) = <[u8; 65]>::try_from(input)
        && let Ok(sig) = crate::secp256k1::RecoverableSignature::from_bytes(&arr)
    {
        let _ = sig.recover_prehash(&[1u8; 32]);
    }
    let _ = crate::secp256k1::Secp256k1PublicKey::from_sec1(input);
    if let Ok(arr) = <[u8; 32]>::try_from(input) {
        let _ = crate::secp256k1::Secp256k1SigningKey::from_bytes(&arr);
        let _ = crate::sharing::FieldElement::from_bytes(&arr);
    }
}

const MAGICS: &[[u8; 4]] = &[
    *b"LGAE", *b"LGVK", *b"LGSK", *b"LGSG", *b"LGEK", *b"LGDK", *b"LGSB", *b"LGWK", *b"LGDI",
    *b"LGKC", *b"LGHB", *b"LGHF", *b"LGQC", *b"LGQP", *b"LGFG", *b"LGFS", *b"LGFC", *b"LGFZ",
    *b"LGCD", *b"LGCO", *b"LGCR", *b"LGCH", *b"LGZA", *b"LGZO", *b"LGZP", *b"LGZS", *b"LGZC",
    *b"LGZH", *b"LGZV", *b"LGZG", *b"LGZR", *b"LGZB", *b"LGPP", *b"LGPS", *b"LGPC", *b"LGXP",
    *b"LGXA", *b"LGXD", *b"LGXH", *b"LGXE", *b"LGXS", *b"LGXF", *b"LGXM", *b"LGXK", *b"LGXG",
    *b"LGXU", *b"LGXR",
];

proptest! {
    #![proptest_config(config())]

    #[test]
    fn arbitrary_bytes_never_panic_any_binary_parser(input in bytes()) {
        parse_all(&input);
    }

    #[test]
    fn framed_bodies_never_panic_any_binary_parser(
        index in 0usize..64,
        body in bytes(),
    ) {
        let magic = MAGICS[index % MAGICS.len()];
        let mut input = magic.to_vec();
        input.extend_from_slice(&body);
        parse_all(&input);
    }

    #[test]
    fn every_magic_with_a_version_byte_never_panics(
        index in 0usize..64,
        tail in framed(*b"LGXX"),
    ) {
        // `framed` writes a magic and a version byte (1, 2 or any); swap in
        // each real magic so every versioned body parser is reached.
        let mut input = tail;
        input[..4].copy_from_slice(&MAGICS[index % MAGICS.len()]);
        parse_all(&input);
    }

    #[test]
    fn mutated_valid_encodings_never_panic(muts in mutations(), which in 0usize..16) {
        let s = &*SAMPLES;
        let mut all: Vec<&[u8]> = vec![&s.envelope, &s.sealed, &s.share];
        all.extend(s.public_keys.iter().map(Vec::as_slice));
        all.extend(s.secret_keys.iter().map(Vec::as_slice));
        all.extend(s.signatures.iter().map(Vec::as_slice));
        all.extend(s.kem_public.iter().map(Vec::as_slice));
        all.extend(s.kem_secret.iter().map(Vec::as_slice));
        let sample = all[which % all.len()];
        parse_all(&mutate(sample, &muts));
    }


    #[test]
    fn jwt_mutations_never_panic(muts in mutations(), raw in bytes()) {
        let s = &*SAMPLES;
        let verifier = crate::jwt::JwtVerifier::new(crate::jwt::Validation::new())
            .with_key(s.jwt_key.clone());
        prop_assert!(verifier.verify(&s.jwt).is_ok());
        let mutated = text_of(&mutate(s.jwt.as_bytes(), &muts));
        let _ = verifier.verify(&mutated);
        let _ = verifier.verify_jws(&mutated);
        let _ = verifier.verify_jws(&text_of(&raw));
    }

    #[test]
    fn merkle_proof_inputs_never_panic(
        index in any::<u64>(),
        size in any::<u64>(),
        old in any::<u64>(),
        path in proptest::collection::vec(any::<[u8; 32]>(), 0..80),
    ) {
        let path: Vec<crate::hash::Digest<32>> =
            path.into_iter().map(crate::hash::Digest::from_bytes).collect();
        let leaf = crate::hash::Digest::from_bytes([1u8; 32]);
        let root = crate::hash::Digest::from_bytes([2u8; 32]);
        let _ = crate::merkle::verify_inclusion(&leaf, index, size, &path, &root);
        let _ = crate::merkle::verify_inclusion(&leaf, index % 64, size % 64, &path, &root);
        let _ = crate::merkle::verify_consistency(old, size, &path, &root, &root);
        let _ = crate::merkle::verify_consistency(old % 64, size % 64, &path, &root, &root);
    }

    #[test]
    fn hash_chain_records_never_panic(
        digests in proptest::collection::vec(".{0,80}", 0..6),
        muts in mutations(),
        start in any::<u64>(),
    ) {
        let Ok(mut chain) = crate::chain::ChainWriter::new("fuzz", crate::hash::HashAlgorithm::Sha256) else {
            return Ok(());
        };
        let mut entries = Vec::new();
        for i in 0..3u64 {
            let record = serde_json::json!({ "n": i });
            if let Ok(link) = chain.append(&record) {
                entries.push((record, link.digest().to_string()));
            }
        }
        let Ok(verifier) = crate::chain::ChainVerifier::new("fuzz") else { return Ok(()) };
        prop_assert!(verifier.verify(entries.clone()).is_ok());
        let mut broken = entries.clone();
        if let Some(e) = broken.get_mut(1) {
            e.1 = text_of(&mutate(e.1.as_bytes(), &muts));
        }
        let _ = verifier.verify(broken);
        let arbitrary: Vec<_> = digests
            .iter()
            .map(|d| (serde_json::json!({ "d": d }), d.clone()))
            .collect();
        let _ = verifier.verify(arbitrary.clone());
        let previous = digests.first().map(String::as_str);
        let _ = verifier.verify_from(start, previous, arbitrary);
    }
}

#[test]
fn valid_encodings_round_trip() {
    let s = &*SAMPLES;
    let env = Envelope::from_bytes(&s.envelope);
    assert_eq!(env.ok().map(|e| e.to_bytes()), Some(s.envelope.clone()));
    for pk in &s.public_keys {
        assert_eq!(
            PublicKey::from_bytes(pk).ok().map(|k| k.to_bytes()),
            Some(pk.clone())
        );
    }
    for sig in &s.signatures {
        assert_eq!(
            Signature::from_bytes(sig).ok().map(|k| k.to_bytes()),
            Some(sig.clone())
        );
    }
    for sk in &s.secret_keys {
        let parsed = SigningKey::from_secret_bytes(sk);
        assert_eq!(
            parsed.ok().map(|k| k.export_secret().expose().to_vec()),
            Some(sk.clone())
        );
    }
    for pk in &s.kem_public {
        let parsed = RecipientPublicKey::from_bytes(pk);
        assert_eq!(parsed.ok().map(|k| k.to_bytes()), Some(pk.clone()));
    }
    for sk in &s.kem_secret {
        let parsed = RecipientSecretKey::from_secret_bytes(sk);
        assert_eq!(
            parsed.ok().map(|k| k.export_secret().expose().to_vec()),
            Some(sk.clone())
        );
    }
    let sealed = SealedBox::from_bytes(&s.sealed);
    assert_eq!(sealed.ok().map(|b| b.to_bytes()), Some(s.sealed.clone()));
    let share = crate::sharing::Share::from_secret_bytes(&s.share);
    assert_eq!(
        share.ok().map(|b| b.to_secret_bytes().expose().to_vec()),
        Some(s.share.clone())
    );
}

/// The software key store's files on disk: a key file and the passphrase
/// check, each mutated, must give typed errors from `open`, `list`,
/// `key_info` and the signer, never a panic.
mod software_store {
    use std::time::Duration;

    use proptest::prelude::*;

    use super::super::{mutate, mutations};
    use crate::kdf::Argon2idParams;
    use crate::keystore::{
        KEY_FILE_EXTENSION, KeyBackend, KeySpec, PASSPHRASE_CHECK_FILE, SoftwareKeyStore,
        SoftwareKeyStoreOptions,
    };

    fn options() -> SoftwareKeyStoreOptions {
        SoftwareKeyStoreOptions::new()
            .argon2_params(Argon2idParams::minimum())
            .lock_timeout(Duration::from_secs(20))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        #[test]
        fn mutated_store_files_never_panic(key_muts in mutations(), check_muts in mutations(), which in 0u8..3) {
            let dir = tempfile::tempdir().map_err(|e| TestCaseError::fail(e.to_string()))?;
            let pass = b"fuzz passphrase";
            {
                let store = SoftwareKeyStore::open(dir.path(), pass, options())
                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                store.generate(KeySpec::signing()).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
            let mut key_file = None;
            for entry in std::fs::read_dir(dir.path()).map_err(|e| TestCaseError::fail(e.to_string()))? {
                let path = entry.map_err(|e| TestCaseError::fail(e.to_string()))?.path();
                if path.extension().is_some_and(|x| x == KEY_FILE_EXTENSION) {
                    key_file = Some(path);
                }
            }
            let Some(key_file) = key_file else { return Err(TestCaseError::fail("no key file")) };
            let check_file = dir.path().join(PASSPHRASE_CHECK_FILE);
            if which != 1 {
                let bytes = std::fs::read(&key_file).map_err(|e| TestCaseError::fail(e.to_string()))?;
                std::fs::write(&key_file, mutate(&bytes, &key_muts)).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
            if which != 0 {
                let bytes = std::fs::read(&check_file).map_err(|e| TestCaseError::fail(e.to_string()))?;
                std::fs::write(&check_file, mutate(&bytes, &check_muts)).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
            if let Ok(store) = SoftwareKeyStore::open(dir.path(), pass, options())
                && let Ok(keys) = store.list()
            {
                for info in keys {
                    let id = info.key_id();
                    let _ = store.key_info(&id);
                    let _ = store.public_key(&id);
                    let _ = store.sign(&id, "fuzz", b"message");
                }
            }
        }
    }
}
