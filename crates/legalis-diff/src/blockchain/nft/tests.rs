use super::*;
use crate::blockchain::authorization::address_of;
use crate::diff;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::sign::SigningKey;

const REGISTRY: &str = "test-registry";

fn breaking_diff(id: &str) -> StatuteDiff {
    let old = Statute::new(id, "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.effect = Effect::new(EffectType::Revoke, "Revoked");
    diff(&old, &new).expect("diff")
}

fn minor_diff(id: &str) -> StatuteDiff {
    let old = Statute::new(id, "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = "New".to_string();
    diff(&old, &new).expect("diff")
}

fn holder() -> (SigningKey, Address) {
    let key = SigningKey::generate(Default::default()).expect("randomness");
    let address = address_of(key.public_key());
    (key, address)
}

/// A registry whose clock stands still.
fn registry() -> NftRegistry {
    let clock = FixedClock::from_unix_seconds(1_700_000_000).expect("in range");
    NftRegistry::with_id(REGISTRY).with_clock(Arc::new(clock))
}

fn signed(
    registry: &NftRegistry,
    token: &str,
    operation: NftOperation,
    key: &SigningKey,
) -> SignedNftOperation {
    registry
        .prepare(token, operation)
        .and_then(|request| request.sign(key))
        .expect("signed")
}

fn give(to: &Address) -> NftOperation {
    NftOperation::Transfer { to: to.clone() }
}

#[test]
fn test_is_mint_worthy() {
    assert!(is_mint_worthy(&breaking_diff("a")));
    assert!(!is_mint_worthy(&minor_diff("b")));
}

#[test]
fn test_mint_creates_token() {
    let mut registry = registry();
    assert!(registry.is_empty());
    let owner = Address::from_key(b"curator");
    let token_id = registry.mint(&breaking_diff("law"), &owner).expect("mint");
    assert_eq!(registry.len(), 1);
    let nft = registry.get(&token_id).expect("token");
    assert_eq!(nft.owner, owner.to_string());
    assert_eq!(nft.metadata.statute_id, "law");
    assert_eq!(nft.metadata.severity, Severity::Major);
    assert_eq!(nft.minted_at, 1_700_000_000);
    assert!(token_id.starts_with("nft-"));
    assert_eq!(nft.provenance.len(), 1);
    assert_eq!(nft.provenance[0].from, None);
    assert!(nft.verify_provenance());
    assert!(
        registry
            .proof(&token_id)
            .expect("proof")
            .verify(REGISTRY)
            .is_ok()
    );
}

#[test]
fn test_mint_is_deterministic_and_rejects_duplicate() {
    let mut registry = registry();
    let owner = Address::from_key(b"curator");
    let d = breaking_diff("law");
    let id1 = registry.mint(&d, &owner).expect("mint1");
    let err = registry.mint(&d, &owner);
    assert!(matches!(err, Err(DiffError::NftError(_))));
    assert_eq!(registry.len(), 1);
    // Determinism: a fresh registry mints the same diff to the same token id.
    let mut other = NftRegistry::new();
    let id2 = other.mint(&d, &owner).expect("mint-other");
    assert_eq!(id1, id2);
}

#[test]
fn test_mint_from_record() {
    let mut registry = registry();
    let owner = Address::from_key(b"curator");
    let record = DiffRecord::from_diff(&breaking_diff("rec"), "alice").expect("record");
    let token_id = registry.mint_from_record(&record, &owner).expect("mint");
    let nft = registry.get(&token_id).expect("token");
    assert_eq!(nft.metadata.diff_hash, record.diff_hash);
}

#[test]
fn a_signed_transfer_moves_the_token() {
    let mut registry = registry();
    let ((alice_key, alice), (bob_key, bob)) = (holder(), holder());
    let token = registry.mint(&breaking_diff("law"), &alice).expect("mint");
    let transfer = signed(&registry, &token, give(&bob), &alice_key);
    registry.submit(&transfer).expect("transfer");
    let nft = registry.get(&token).expect("token");
    assert_eq!(nft.owner, bob.to_string());
    assert_eq!(nft.provenance.len(), 2);
    assert_eq!(nft.provenance[1].from.as_deref(), Some(alice.as_str()));
    assert!(nft.verify_provenance());
    assert_eq!(registry.tokens_of(&bob), vec![token.clone()]);
    assert!(registry.tokens_of(&alice).is_empty());

    // Back to Alice: her first signature is not good a second time.
    let back = signed(&registry, &token, give(&alice), &bob_key);
    registry.submit(&back).expect("transfer");
    assert!(registry.submit(&transfer).is_err());
    assert_eq!(registry.owner_of(&token), Some(alice));
    assert_eq!(registry.operations_of(&token).len(), 2);
}

#[test]
fn only_the_owner_moves_or_burns() {
    let mut registry = registry();
    let ((alice_key, alice), (mallory_key, mallory)) = (holder(), holder());
    let token = registry.mint(&breaking_diff("law"), &alice).expect("mint");
    for operation in [give(&mallory), NftOperation::Burn] {
        let request = registry.prepare(&token, operation).expect("request");
        assert!(matches!(
            request.clone().sign(&mallory_key),
            Err(DiffError::AccessDenied(_))
        ));
        // Around the check in `sign`: Mallory's own request, then with the
        // owner's name put in, and a signed one with another operation.
        let own = NftRequest {
            owner: mallory.clone(),
            ..request.clone()
        };
        let own = own.sign(&mallory_key).expect("signed");
        assert!(registry.submit(&own).is_err());
        let mut forged = serde_json::to_value(&own).expect("json");
        forged["request"] = serde_json::to_value(&request).expect("json");
        let forged: SignedNftOperation = serde_json::from_value(forged).expect("well-formed");
        assert!(matches!(
            registry.submit(&forged),
            Err(DiffError::AccessDenied(_))
        ));
        let bob = signed(
            &registry,
            &token,
            give(&Address::from_label("bob")),
            &alice_key,
        );
        let mut swapped = serde_json::to_value(&bob).expect("json");
        swapped["request"] = serde_json::to_value(&request).expect("json");
        let swapped: SignedNftOperation = serde_json::from_value(swapped).expect("well-formed");
        assert!(matches!(
            registry.submit(&swapped),
            Err(DiffError::AuthenticationFailed(_))
        ));
    }
    assert_eq!(registry.owner_of(&token), Some(alice));
}

#[test]
fn a_signature_is_for_one_registry() {
    let (key, alice) = holder();
    let mut one = registry();
    let clock = one.clock.clone();
    let mut two = NftRegistry::with_id("other").with_clock(clock);
    let token = one.mint(&breaking_diff("law"), &alice).expect("mint");
    assert_eq!(
        two.mint(&breaking_diff("law"), &alice).expect("mint"),
        token
    );
    let burn = signed(&one, &token, NftOperation::Burn, &key);
    assert!(matches!(two.submit(&burn), Err(DiffError::NftError(_))));
    one.submit(&burn).expect("burned");
}

#[test]
fn a_signature_does_not_survive_burning_and_minting_anew() {
    let mut registry = registry();
    let (key, alice) = holder();
    let diff = breaking_diff("law");
    let token = registry.mint(&diff, &alice).expect("mint");
    let first = registry.get(&token).cloned();
    let burn = signed(&registry, &token, NftOperation::Burn, &key);
    registry.submit(&burn).expect("burned");
    assert!(registry.is_empty());
    assert!(registry.get(&token).is_none());
    assert!(registry.tokens_of(&alice).is_empty());
    assert_eq!(registry.operations_of(&token), std::slice::from_ref(&burn));

    // In the same second, so the new token is equal to the old one.
    registry.mint(&diff, &alice).expect("minted anew");
    assert_eq!(registry.get(&token).cloned(), first);
    assert!(registry.operations_of(&token).is_empty());
    assert!(registry.submit(&burn).is_err());
    assert_eq!(registry.len(), 1);
}

#[test]
fn requests_that_make_no_sense_are_refused() {
    let mut registry = registry();
    let (_, alice) = holder();
    let token = registry.mint(&breaking_diff("law"), &alice).expect("mint");
    assert!(registry.prepare(&token, give(&alice)).is_err());
    assert!(registry.prepare("nft-missing", NftOperation::Burn).is_err());
    assert!(registry.proof("nft-missing").is_err());
}

#[test]
fn a_proof_shows_every_transfer() {
    let mut registry = registry();
    let holders = [holder(), holder(), holder()];
    let token = registry
        .mint(&breaking_diff("law"), &holders[0].1)
        .expect("mint");
    for pair in holders.windows(2) {
        let transfer = signed(&registry, &token, give(&pair[1].1), &pair[0].0);
        registry.submit(&transfer).expect("transfer");
    }
    let proof = registry.proof(&token).expect("proof");
    let json = serde_json::to_string(&proof).expect("json");
    let proof: NftProof = serde_json::from_str(&json).expect("read");
    proof.verify(REGISTRY).expect("signed");
    assert!(proof.verify("other").is_err());

    // Whoever alters the provenance can compute its hashes anew.
    let rebuild = |token: &mut DiffNft| {
        let mut head = ZERO_HASH.to_string();
        for entry in &mut token.provenance {
            *entry = make_provenance(
                &token.token_id,
                entry.from.as_deref(),
                &entry.to,
                entry.timestamp,
                &head,
            );
            head.clone_from(&entry.entry_hash);
        }
    };
    let mut stolen = proof.clone();
    stolen.token.provenance[2].to = "mallory".to_string();
    stolen.token.owner = "mallory".to_string();
    assert!(!stolen.token.verify_provenance());
    rebuild(&mut stolen.token);
    assert!(stolen.token.verify_provenance(), "consistent, but unsigned");
    assert!(stolen.verify(REGISTRY).is_err());

    let mut skipped = proof.clone();
    skipped.token.provenance.remove(1);
    rebuild(&mut skipped.token);
    assert!(!skipped.token.verify_provenance(), "an owner is missing");

    let edits: [fn(&mut NftProof); 4] = [
        |p| drop(p.transfers.pop()),
        |p| p.transfers.swap(0, 1),
        |p| p.transfers[1] = p.transfers[0].clone(),
        |p| p.token.metadata.statute_id.push('x'),
    ];
    for edit in edits {
        let mut forged = proof.clone();
        edit(&mut forged);
        assert!(forged.verify(REGISTRY).is_err());
    }
}

#[test]
fn test_token_uri_roundtrip() {
    let mut registry = registry();
    let alice = Address::from_key(b"alice");
    let token_id = registry.mint(&breaking_diff("law"), &alice).expect("mint");
    let nft = registry.get(&token_id).expect("token");
    let uri = nft.token_uri().expect("uri");
    let parsed: NftMetadata = serde_json::from_str(&uri).expect("parse");
    assert_eq!(parsed, nft.metadata);
    assert!(uri.contains("Statute Diff"));
}

#[test]
fn test_two_statutes_distinct_tokens() {
    let mut registry = registry();
    let owner = Address::from_key(b"curator");
    let id1 = registry
        .mint(&breaking_diff("alpha"), &owner)
        .expect("mint1");
    let id2 = registry
        .mint(&breaking_diff("beta"), &owner)
        .expect("mint2");
    assert_ne!(id1, id2);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.tokens_of(&owner).len(), 2);
}

#[test]
fn what_is_signed_is_fixed() {
    // Written out by hand: stored signatures depend on it.
    let mut request = NftRequest {
        registry: "r".into(),
        token_id: "nft-1".into(),
        owner: Address::from_label("alice"),
        sequence: 3,
        provenance_head: "ab".into(),
        operation: give(&Address::from_label("bob")),
    };
    let text = |request: &NftRequest| {
        let bytes = legalis_crypto::canonical::to_canonical_bytes(&request.payload());
        String::from_utf8(bytes.expect("canonical")).expect("JSON is text")
    };
    assert_eq!(
        text(&request),
        r#"["r","nft-1","alice","3","ab","transfer","bob"]"#
    );
    request.operation = NftOperation::Burn;
    assert_eq!(
        text(&request),
        r#"["r","nft-1","alice","3","ab","burn",null]"#
    );
}
