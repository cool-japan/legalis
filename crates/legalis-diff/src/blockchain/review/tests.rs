use super::*;
use crate::blockchain::{Action, Clause, ContractEngine, SmartContract, Trigger};
use legalis_core::{Effect, EffectType, Statute};
use serde_json::{Value, json};

fn record(title: &str) -> DiffRecord {
    let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = title.to_string();
    DiffRecord::from_diff(&crate::diff(&old, &new).expect("diff"), "alice").expect("record")
}

fn key() -> SigningKey {
    SigningKey::generate(Default::default()).expect("randomness")
}

fn addresses(keys: &[SigningKey]) -> Vec<Address> {
    keys.iter()
        .map(|key| address_of(key.public_key()))
        .collect()
}

/// Three approvers, two of whom are needed; under review.
fn open() -> (ReviewWorkflow, [SigningKey; 3]) {
    let keys = [key(), key(), key()];
    let mut review =
        ReviewWorkflow::open("review-1", &record("New"), addresses(&keys), 2).expect("opened");
    review.submit_for_review().expect("submitted");
    (review, keys)
}

fn approve(review: &mut ReviewWorkflow, key: &SigningKey) -> DiffResult<()> {
    review.approve(&review.request().sign(key)?)
}

#[test]
fn two_approvers_are_two_people() {
    let (mut review, keys) = open();
    approve(&mut review, &keys[0]).expect("first");
    assert!(approve(&mut review, &keys[0]).is_err(), "the same person");
    assert!(review.enact().is_err());
    assert_eq!(review.state(), WorkflowState::UnderReview);
    approve(&mut review, &keys[2]).expect("second");
    assert_eq!(review.state(), WorkflowState::Approved);
    assert_eq!(review.approved_by().count(), 2);
    review.enact().expect("enacted");
    assert!(review.freeze().is_err());
    assert!(review.raise_required(3).is_err());
}

#[test]
fn nobody_else_approves() {
    let (mut review, keys) = open();
    let stranger = key();
    assert!(matches!(
        approve(&mut review, &stranger),
        Err(DiffError::AccessDenied(_))
    ));
    // The stranger's signature under the name of an approver.
    let mut forged = review.request().sign(&stranger).expect("signed");
    forged.approver = address_of(keys[0].public_key());
    assert!(matches!(
        review.approve(&forged),
        Err(DiffError::AccessDenied(_))
    ));
    // The approver's signature under another request.
    let mut other = review.request();
    other.diff_hash = "0".repeat(64);
    let mut moved = other.sign(&keys[0]).expect("signed");
    assert!(review.approve(&moved).is_err());
    moved.request = review.request();
    assert!(matches!(
        review.approve(&moved),
        Err(DiffError::AuthenticationFailed(_))
    ));
    assert_eq!(review.approved_by().count(), 0);
}

#[test]
fn an_approval_is_for_one_round() {
    let (mut review, keys) = open();
    let first = review.request().sign(&keys[0]).expect("signed");
    review.approve(&first).expect("approved");
    review.freeze().expect("frozen");
    review.submit_for_review().expect("again");
    assert_eq!(review.approved_by().count(), 0);
    assert!(review.approve(&first).is_err());
    assert_eq!(review.request().round(), 2);
    approve(&mut review, &keys[0]).expect("anew");
}

#[test]
fn a_review_that_cannot_be_decided_is_not_opened() {
    let one = addresses(&[key()]);
    let twice = [one[0].clone(), one[0].clone()];
    assert!(ReviewWorkflow::open("r", &record("New"), twice, 2).is_err());
    assert!(ReviewWorkflow::open("r", &record("New"), one.clone(), 0).is_err());
    let mut altered = record("New");
    altered.diff_hash = "0".repeat(64);
    assert!(matches!(
        ReviewWorkflow::open("r", &altered, one, 1),
        Err(DiffError::ChainIntegrity(_))
    ));
}

#[test]
fn the_number_of_approvals_only_grows() {
    let (mut review, keys) = open();
    review.raise_required(1).expect("no change");
    assert_eq!(review.approvals_required(), 2);
    approve(&mut review, &keys[0]).expect("first");
    approve(&mut review, &keys[1]).expect("second");
    assert!(review.raise_required(4).is_err(), "three approvers");
    review.raise_required(3).expect("raised");
    assert_eq!(review.state(), WorkflowState::UnderReview);
    approve(&mut review, &keys[2]).expect("third");
    review.enact().expect("enacted");
}

#[test]
fn a_stored_review_is_checked_when_it_is_read() {
    let (mut review, keys) = open();
    approve(&mut review, &keys[0]).expect("first");
    let stored = serde_json::to_value(&review).expect("json");
    let mut read: ReviewWorkflow = serde_json::from_value(stored.clone()).expect("read");
    assert_eq!(read, review);
    approve(&mut read, &keys[1]).expect("second");
    let approved = serde_json::to_value(&read).expect("json");
    assert!(serde_json::from_value::<ReviewWorkflow>(approved.clone()).is_ok());

    let first = address_of(keys[0].public_key()).to_string();
    let third = address_of(keys[2].public_key()).to_string();
    type Edit<'a> = &'a dyn Fn(&mut Value);
    let edits: [(&Value, Edit<'_>); 12] = [
        (&stored, &|v| v["state"] = json!("Approved")),
        (&stored, &|v| v["state"] = json!("Enacted")),
        (&stored, &|v| v["state"] = json!("Proposed")),
        (&stored, &|v| v["required"] = json!(0)),
        (&stored, &|v| v["version"] = json!(2)),
        (&stored, &|v| v["round"] = json!(2)),
        (&approved, &|v| v["diff_hash"] = json!("0".repeat(64))),
        // Fewer approvals than the approver was told.
        (&stored, &|v| {
            v["required"] = json!(1);
            v["state"] = json!("Approved");
        }),
        (&stored, &|v| {
            v["required"] = json!(1);
            v["minimum"] = json!(1);
            v["state"] = json!("Approved");
        }),
        // Other approvers than the approver was told.
        (&stored, &|v| {
            if let Some(list) = v["approvers"].as_array_mut() {
                list.push(json!("mallory"));
            }
        }),
        (&stored, &|v| {
            if let Some(list) = v["approvers"].as_array_mut() {
                list.retain(|approver| *approver != json!(third));
            }
        }),
        // The one approval again, under another name.
        (&stored, &|v| {
            v["approvals"][&third] = v["approvals"][&first].clone();
            v["state"] = json!("Approved");
        }),
    ];
    for (at, (base, edit)) in edits.into_iter().enumerate() {
        let mut value = base.clone();
        edit(&mut value);
        assert!(
            serde_json::from_value::<ReviewWorkflow>(value).is_err(),
            "edit {at}"
        );
    }
}

fn contract(actions: Vec<Action>) -> SmartContract {
    SmartContract::new("c", "c").with_clause(Clause::new(Trigger::Always, actions))
}

#[test]
fn a_contract_drives_a_review_but_does_not_approve() {
    let engine = ContractEngine::default();
    let keys = [key(), key()];
    let mut review =
        ReviewWorkflow::open("r", &record("New"), addresses(&keys), 1).expect("opened");
    let contract_two = contract(vec![Action::RequireApprovals(2)]);
    assert!(
        engine
            .execute_with_review(&contract_two, &record("Other"), &mut review)
            .is_err(),
        "another diff"
    );
    engine
        .execute_with_review(&contract_two, &record("New"), &mut review)
        .expect("executed");
    assert_eq!(review.state(), WorkflowState::UnderReview);
    assert_eq!(review.approvals_required(), 2);

    // A contract that fails leaves the review as it was.
    let approving = contract(vec![
        Action::FreezeStatute,
        Action::AdvanceWorkflow(WorkflowStep::SubmitForReview),
        Action::AdvanceWorkflow(WorkflowStep::Approve),
    ]);
    let before = review.clone();
    assert!(
        engine
            .execute_with_review(&approving, &record("New"), &mut review)
            .is_err()
    );
    assert_eq!(review, before);

    for key in &keys {
        approve(&mut review, key).expect("approved");
    }
    let enacting = contract(vec![Action::AdvanceWorkflow(WorkflowStep::Enact)]);
    engine
        .execute_with_review(&enacting, &record("New"), &mut review)
        .expect("executed");
    assert_eq!(review.state(), WorkflowState::Enacted);
}

#[test]
fn what_is_signed_is_fixed() {
    // Written out by hand: stored approvals depend on it.
    let request = ApprovalRequest {
        review: "r".into(),
        statute_id: "law".into(),
        diff_hash: "ab".into(),
        round: 2,
        approvers: ["b", "a"].map(Address::from_label).into(),
        minimum: 1,
    };
    let bytes = legalis_crypto::canonical::to_canonical_bytes(&request.payload());
    assert_eq!(
        String::from_utf8(bytes.expect("canonical")).expect("JSON is text"),
        r#"["approve","r","law","ab","2",["a","b"],"1"]"#
    );
}
