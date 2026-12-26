//! What this version does with data that 0.1.6 wrote (see `tests/defects.rs`
//! for how the files in `tests/data/v016` were made).

use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_crypto::sign::{TrustStore, Validity};
use legalis_diff::blockchain::ledger::DiffLedger;
use legalis_diff::blockchain::{DiffNft, LegalWorkflow, NftProof, TokenTransaction, WorkflowState};
use legalis_diff::governance::audit_log::{EnterpriseAuditEntry, verify_entries};
use legalis_diff::governance::sso::{
    InMemoryIdentityProvider, OidcIdToken, SamlAssertion, SsoProvider, SsoToken,
};
use legalis_diff::quantum::{QuantumFingerprint, QuantumSafeSignature};
use legalis_diff::security::{
    AuditTrail, EncryptedDiff, EncryptionKey, KeyPair, LEGACY_V016_GENERATED_KEY, SignatureStatus,
    SignedDiff, decrypt_diff, decrypt_legacy_v016, encrypt_diff, re_sign_diff, signature_status,
    verify_signature, verify_with,
};

fn load<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/v016")
        .join(name);
    let text = std::fs::read_to_string(path).expect("fixture");
    serde_json::from_str(&text).expect("still deserializes")
}

fn trusting(keypair: &KeyPair) -> TrustStore {
    let mut trusted = TrustStore::new();
    trusted
        .insert(
            keypair.public_key().to_key().expect("a key"),
            Validity::unbounded(),
        )
        .expect("inserted");
    trusted
}

fn clock() -> FixedClock {
    FixedClock::from_unix_seconds(1_800_000_000).expect("in range")
}

#[test]
fn a_signature_of_016_is_never_valid_and_can_be_replaced() {
    let old: SignedDiff = load("signed_diff.json");
    let keypair = KeyPair::try_generate().expect("key");
    let trusted = trusting(&keypair);
    // 0.1.6 accepted it with its own, public, placeholder key.
    assert!(!verify_signature(&old, &old.signer_public_key).expect("checked"));
    assert_eq!(
        signature_status(&old, &trusted).expect("checked"),
        SignatureStatus::LegacyUnverifiable
    );
    assert!(verify_with(&old, &trusted).is_err());

    let new = re_sign_diff(&old, &keypair, &clock()).expect("signed");
    assert!(verify_with(&new, &trusted).is_ok());
    assert_eq!(new.diff.changes.len(), old.diff.changes.len());
    assert_eq!(new.signed_at, 1_800_000_000);
}

#[test]
fn a_ciphertext_of_016_is_read_only_by_the_legacy_reader() {
    for (file, key) in [
        ("encrypted_diff.json", LEGACY_V016_GENERATED_KEY),
        (
            "encrypted_diff_own_key.json",
            b"0123456789abcdef".as_slice(),
        ),
    ] {
        let old: EncryptedDiff = load(file);
        let new_key = EncryptionKey::try_generate().expect("key");
        assert!(old.is_legacy());
        assert!(decrypt_diff(&old, &new_key).is_err());
        assert!(decrypt_diff(&old, &EncryptionKey::from_bytes(key.to_vec())).is_err());
        let diff = decrypt_legacy_v016(&old, key).expect("read");
        assert_eq!(diff.statute_id, "law-1");
        assert!(decrypt_legacy_v016(&old, b"").is_err());
        assert!(decrypt_legacy_v016(&old, b"another key").is_err());
        let new = encrypt_diff(&diff, &new_key).expect("encrypted");
        assert!(decrypt_legacy_v016(&new, key).is_err());
    }
}

#[test]
fn an_audit_trail_of_016_has_to_be_signed_again() {
    let old: AuditTrail = load("audit_trail.json");
    let keypair = KeyPair::try_generate().expect("key");
    let trusted = trusting(&keypair);
    assert!(old.is_legacy());
    assert!(old.verify_with(&trusted).is_err());
    assert!(old.verify_consistency().is_err());
    let mut continued = old.clone();
    assert!(
        continued
            .try_add_entry("alice", "view_diff", "d", &keypair)
            .is_err()
    );
    let new = old.re_sign("auditor", &keypair, &clock()).expect("signed");
    assert!(new.verify_with(&trusted).is_ok());
    assert_eq!(new.entries.len(), old.entries.len() + 1);
    assert_eq!(new.entries[0].timestamp, old.entries[0].timestamp);
}

#[test]
fn a_quantum_signature_of_016_is_refused() {
    let old: QuantumSafeSignature = load("quantum_signature.json");
    let signed: SignedDiff = load("signed_diff.json");
    let keypair = KeyPair::try_generate().expect("key");
    let key = keypair.public_key().to_key().expect("a key");
    assert!(old.verify_with_key(&signed.diff, &key).is_err());
    assert!(old.verify_with(&signed.diff, &trusting(&keypair)).is_err());
}

#[test]
fn sso_tokens_of_016_have_to_be_issued_again() {
    let idp =
        InMemoryIdentityProvider::new("https://idp.example", "legalis-diff", b"shared-secret");
    let now = Utc
        .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .single()
        .expect("valid instant");
    let oidc: OidcIdToken = load("sso_oidc.json");
    let saml: SamlAssertion = load("sso_saml.json");
    for token in [SsoToken::Oidc(oidc), SsoToken::Saml(saml)] {
        let err = idp.validate(&token, now).expect_err("refused");
        assert!(err.to_string().contains("0.1.6"), "{err}");
    }
}

#[test]
fn a_ledger_and_an_audit_log_of_016_still_verify() {
    let ledger: DiffLedger = load("ledger.json");
    ledger.validate().expect("the hashes have not changed");

    let genesis = "0".repeat(64);
    let mut entries: Vec<EnterpriseAuditEntry> = load("enterprise_audit_entries.json");
    assert!(verify_entries(&entries, &genesis).ok);
    entries[1].actor = "mallory".to_string();
    assert_eq!(verify_entries(&entries, &genesis).first_broken_seq, Some(1));
}

#[test]
fn the_provenance_of_an_nft_of_016_is_consistent_but_not_authorized() {
    let nft: DiffNft = load("diff_nft.json");
    assert!(nft.verify_provenance(), "the hashes have not changed");
    let mut altered = nft.clone();
    altered.provenance[1].to = "mallory".to_string();
    assert!(!altered.verify_provenance());
    // 0.1.6 kept no agreement of the owner to the transfer it recorded.
    let proof = NftProof {
        token: nft,
        transfers: Vec::new(),
    };
    assert!(proof.verify("legalis-diff").is_err());
}

#[test]
fn a_token_transaction_of_016_is_read_and_not_verified() {
    let old: TokenTransaction = load("token_transaction.json");
    assert!(old.is_legacy());
    assert_eq!((old.amount, old.fee, old.nonce), (300, 10, 0));
    let err = old.verify("legalis-diff").expect_err("refused");
    assert!(err.to_string().contains("0.1.6"), "{err}");
}

#[test]
fn a_workflow_of_016_goes_on_with_named_approvals_only() {
    // Two of three approvals, both given by one caller.
    let mut old: LegalWorkflow = load("legal_workflow.json");
    assert_eq!((old.state, old.approvals), (WorkflowState::UnderReview, 2));
    assert!(old.approve().is_err());
    assert_eq!(old.state, WorkflowState::UnderReview);
}

#[test]
fn a_fingerprint_of_016_is_read_and_compared_with_nothing() {
    let old: QuantumFingerprint = load("quantum_fingerprint.json");
    assert!(old.is_legacy() && old.components.len() == 8);
    assert!(old.try_fidelity(&old).is_err());
    assert_eq!(old.fidelity(&old), 0.0);
    let law = legalis_core::Statute::new(
        "law-1",
        "Old title",
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "Benefit"),
    );
    let new = QuantumFingerprint::new(&law, 8);
    assert!(!new.is_legacy() && new.try_fidelity(&old).is_err());
}
