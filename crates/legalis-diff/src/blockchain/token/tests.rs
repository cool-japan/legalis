use super::*;
use crate::blockchain::authorization::address_of;

const LEDGER: &str = "test-ledger";

fn key() -> SigningKey {
    SigningKey::generate(Default::default()).expect("randomness")
}

struct Holder {
    key: SigningKey,
    address: Address,
}

impl Holder {
    fn new() -> Self {
        let key = key();
        let address = address_of(key.public_key());
        Self { key, address }
    }

    fn sign(&self, nonce: u64, operation: TokenOperation) -> SignedTransaction {
        SignedTransaction::sign(LEDGER, nonce, operation, &self.key).expect("signed")
    }
}

fn funded(amount: u64) -> (TokenLedger, Holder) {
    let holder = Holder::new();
    let mut ledger = TokenLedger::with_id(LEDGER);
    ledger.mint(&holder.address, amount).expect("mint");
    (ledger, holder)
}

fn transfer(to: &Address, amount: u64, fee: u64) -> TokenOperation {
    TokenOperation::Transfer {
        to: to.clone(),
        amount,
        fee,
    }
}

fn bob() -> Address {
    Address::from_label("bob")
}

fn charge(operation: ApiOperation, pricing: &PricingTable) -> TokenOperation {
    TokenOperation::Charge {
        operation,
        price: pricing.price_of(operation),
    }
}

#[test]
fn a_transfer_moves_tokens_and_the_fee() {
    let (mut ledger, alice) = funded(1000);
    assert_eq!(ledger.total_supply(), 1000);
    ledger
        .submit(&alice.sign(0, transfer(&bob(), 300, 10)))
        .expect("transfer");
    assert_eq!(ledger.balance(&alice.address), 690);
    assert_eq!(ledger.balance(&bob()), 300);
    assert_eq!(ledger.balance(&ledger.treasury_address()), 10);
    assert_eq!(ledger.total_supply(), 1000);
    // To oneself: only the fee is gone.
    ledger
        .submit(&alice.sign(1, transfer(&alice.address, 600, 5)))
        .expect("transfer");
    assert_eq!(ledger.balance(&alice.address), 685);
}

#[test]
fn every_operation_uses_up_its_nonce() {
    let (mut ledger, alice) = funded(1000);
    let pricing = PricingTable::new();
    let first = alice.sign(0, transfer(&bob(), 100, 0));
    let burn = alice.sign(1, TokenOperation::Burn { amount: 50 });
    let call = alice.sign(2, charge(ApiOperation::ComputeDiff, &pricing));
    assert!(ledger.submit(&burn).is_err(), "not its turn");
    ledger.submit(&first).expect("transfer");
    ledger.submit(&burn).expect("burn");
    assert_eq!(ledger.submit_charge(&call, &pricing).expect("charge"), 1);
    for used in [&first, &burn] {
        assert!(matches!(
            ledger.submit(used),
            Err(DiffError::InvalidTransaction(_))
        ));
    }
    assert!(ledger.submit_charge(&call, &pricing).is_err());
    assert_eq!(ledger.balance(&alice.address), 849);
    assert_eq!(ledger.total_supply(), 950);
    assert_eq!(ledger.expected_nonce(&alice.address), 3);
}

#[test]
fn an_altered_or_foreign_transaction_changes_nothing() {
    let (mut ledger, alice) = funded(1000);
    let mallory = Holder::new();
    let signed = alice.sign(0, transfer(&bob(), 300, 10));
    let json = serde_json::to_value(&signed).expect("json");
    let forge = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut value = json.clone();
        edit(&mut value);
        serde_json::from_value::<SignedTransaction>(value).expect("well-formed")
    };
    let stolen = serde_json::to_value(mallory.sign(0, transfer(&bob(), 300, 10))).expect("json");
    let forgeries = [
        forge(&|v| v["operation"]["Transfer"]["amount"] = 999.into()),
        forge(&|v| v["operation"]["Transfer"]["fee"] = 0.into()),
        forge(&|v| v["operation"]["Transfer"]["to"] = "mallory".into()),
        forge(&|v| v["operation"] = serde_json::json!({"Burn": {"amount": 300}})),
        forge(&|v| v["authorization"] = stolen["authorization"].clone()),
        forge(&|v| {
            v["authorization"]["signature"] = stolen["authorization"]["signature"].clone();
        }),
    ];
    for forged in &forgeries {
        assert!(forged.verify().is_err());
        assert!(matches!(
            ledger.submit(forged),
            Err(DiffError::AccessDenied(_) | DiffError::AuthenticationFailed(_))
        ));
    }
    // Signed for another ledger, whatever the copy claims.
    let elsewhere =
        SignedTransaction::sign("other", 0, transfer(&bob(), 1, 0), &alice.key).expect("signed");
    assert!(ledger.submit(&elsewhere).is_err());
    let mut relabelled = serde_json::to_value(&elsewhere).expect("json");
    relabelled["ledger"] = LEDGER.into();
    let relabelled: SignedTransaction = serde_json::from_value(relabelled).expect("well-formed");
    assert!(ledger.submit(&relabelled).is_err());

    assert_eq!(ledger.balance(&alice.address), 1000);
    assert_eq!(ledger.expected_nonce(&alice.address), 0);
    ledger.submit(&signed).expect("the original is still good");
}

#[test]
fn a_transaction_that_is_not_covered_changes_nothing() {
    let (mut ledger, alice) = funded(100);
    let root = ledger.state_root();
    for operation in [
        transfer(&bob(), 100, 1),
        TokenOperation::Burn { amount: 101 },
    ] {
        assert!(matches!(
            ledger.submit(&alice.sign(0, operation)),
            Err(DiffError::InsufficientBalance {
                available: 100,
                required: 101,
                ..
            })
        ));
    }
    let overflow = alice.sign(0, transfer(&bob(), u64::MAX, 1));
    assert!(matches!(
        ledger.submit(&overflow),
        Err(DiffError::InvalidTransaction(_))
    ));
    assert_eq!(ledger.state_root(), root);
}

#[test]
fn numbers_of_full_size_are_signed_exactly() {
    let (mut ledger, alice) = funded(u64::MAX);
    assert!(ledger.mint(&bob(), 1).is_err());
    assert_eq!(ledger.balance(&bob()), 0);
    let signed = alice.sign(0, transfer(&bob(), u64::MAX, 0));
    let mut less = serde_json::to_value(&signed).expect("json");
    less["operation"]["Transfer"]["amount"] = (u64::MAX - 1).into();
    let less: SignedTransaction = serde_json::from_value(less).expect("well-formed");
    assert!(ledger.submit(&less).is_err());
    ledger.submit(&signed).expect("transfer");
    assert_eq!(ledger.balance(&bob()), u64::MAX);
}

#[test]
fn a_charge_costs_what_the_payer_agreed_to() {
    let (mut ledger, alice) = funded(100);
    let pricing = PricingTable::new();
    let call = alice.sign(0, charge(ApiOperation::LlmExplanation, &pricing));
    let dearer = PricingTable::new().with_price(ApiOperation::LlmExplanation, 99);
    assert!(ledger.submit_charge(&call, &dearer).is_err());
    assert!(ledger.submit(&call).is_err(), "needs the price list");
    assert_eq!(ledger.submit_charge(&call, &pricing).expect("charge"), 10);
    assert_eq!(ledger.balance(&alice.address), 90);
    assert_eq!(ledger.spent(&alice.address), 10);
    assert_eq!(ledger.balance(&ledger.treasury_address()), 10);
    let burn = alice.sign(1, TokenOperation::Burn { amount: 1 });
    assert!(ledger.submit_charge(&burn, &pricing).is_err());

    assert!(ledger.can_pay(&alice.address, ApiOperation::LlmExplanation, &pricing));
    assert!(!ledger.can_pay(&alice.address, ApiOperation::LlmExplanation, &dearer));
}

#[test]
fn a_usage_report_counts_the_calls() {
    let (mut ledger, alice) = funded(100);
    let pricing = PricingTable::new();
    for (nonce, operation) in [
        ApiOperation::ComputeDiff,
        ApiOperation::ComputeDiff,
        ApiOperation::SemanticAnalysis,
    ]
    .into_iter()
    .enumerate()
    {
        let call = alice.sign(nonce as u64, charge(operation, &pricing));
        ledger.submit_charge(&call, &pricing).expect("charge");
    }
    let report = ledger.usage_report(&alice.address);
    assert_eq!((report.calls, report.total_spent), (3, 5));
    assert_eq!(report.by_operation.get("ComputeDiff"), Some(&2));
    assert_eq!(report.by_operation.get("SemanticAnalysis"), Some(&1));
}

#[test]
fn a_third_party_checks_the_record_of_a_transfer() {
    let (_, alice) = funded(0);
    let signed = alice.sign(7, transfer(&bob(), 5, 1));
    let record = signed
        .to_transfer_record()
        .expect("json")
        .expect("transfer");
    let json = serde_json::to_string(&record).expect("json");
    let read: TokenTransaction = serde_json::from_str(&json).expect("read");
    assert_eq!(read, record);
    assert_eq!(read.verify(LEDGER).expect("signed"), alice.key.key_id());
    assert!(read.verify("other").is_err());
    let edits: [fn(&mut TokenTransaction); 7] = [
        |t| t.amount += 1,
        |t| t.fee += 1,
        |t| t.nonce += 1,
        |t| t.to.push('x'),
        |t| t.from = "alice".into(),
        |t| t.auth_tag = "v1:{}".into(),
        |t| t.auth_tag.clear(),
    ];
    for edit in edits {
        let mut forged = record.clone();
        edit(&mut forged);
        assert!(forged.verify(LEDGER).is_err());
    }
    let burn = alice.sign(0, TokenOperation::Burn { amount: 1 });
    assert!(burn.to_transfer_record().expect("json").is_none());
}

#[test]
#[allow(deprecated)]
fn the_old_entry_points_sign_with_an_exported_key_only() {
    let (mut ledger, alice) = funded(1000);
    let secret = alice.key.export_secret();
    let secret = secret.expose();
    let pricing = PricingTable::new();
    let record = ledger
        .transfer(secret, &bob(), 300, 10, 0)
        .expect("transfer");
    assert!(record.verify(LEDGER).is_ok());
    assert!(ledger.transfer(secret, &bob(), 1, 0, 0).is_err(), "nonce");
    ledger.burn(secret, 90).expect("burn");
    assert_eq!(
        ledger
            .charge(secret, ApiOperation::ComputeDiff, &pricing)
            .expect("charge"),
        1
    );
    assert!(ledger.can_afford(secret, ApiOperation::ComputeDiff, &pricing));
    assert_eq!(ledger.balance(&alice.address), 599);

    // A secret of 0.1.6, with tokens at the address 0.1.6 gave it.
    let old = b"alice-secret-key";
    ledger.mint(&Address::from_key(old), 100).expect("mint");
    let refused = ledger.transfer(old, &bob(), 1, 0, 0);
    assert!(matches!(refused, Err(DiffError::AuthenticationFailed(_))));
    assert!(ledger.burn(old, 1).is_err());
    assert!(
        ledger
            .charge(old, ApiOperation::ComputeDiff, &pricing)
            .is_err()
    );
    assert!(!ledger.can_afford(old, ApiOperation::ComputeDiff, &pricing));
}

#[test]
fn test_pricing_table_defaults_and_override() {
    let table = PricingTable::new().with_price(ApiOperation::ComputeDiff, 99);
    assert_eq!(table.price_of(ApiOperation::ComputeDiff), 99);
    assert_eq!(table.price_of(ApiOperation::LlmExplanation), 10);
}

#[test]
fn test_state_root_changes_with_state() {
    let alice = Address::from_label("alice");
    let mut ledger = TokenLedger::new();
    let empty = ledger.state_root();
    ledger.mint(&alice, 100).expect("mint");
    assert_ne!(empty, ledger.state_root());
    // Deterministic: same state -> same root.
    let mut other = TokenLedger::new();
    other.mint(&alice, 100).expect("mint");
    assert_eq!(ledger.state_root(), other.state_root());
}

#[test]
fn what_is_signed_is_fixed() {
    // Written out by hand: stored transactions depend on it.
    let text = |operation: &TokenOperation| {
        let payload = signed::payload("l", &bob(), u64::MAX, operation);
        let bytes = legalis_crypto::canonical::to_canonical_bytes(&payload).expect("canonical");
        String::from_utf8(bytes).expect("JSON is text")
    };
    assert_eq!(
        text(&transfer(&Address::from_label("eve"), 300, 10)),
        r#"["l","bob","18446744073709551615","transfer",["eve","300","10"]]"#
    );
    assert_eq!(
        text(&TokenOperation::Burn { amount: 7 }),
        r#"["l","bob","18446744073709551615","burn",["7"]]"#
    );
    assert_eq!(
        text(&charge(ApiOperation::ChainAnchor, &PricingTable::new())),
        r#"["l","bob","18446744073709551615","charge",["ChainAnchor","4"]]"#
    );
}
