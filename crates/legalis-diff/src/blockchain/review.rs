//! Reviews of a recorded diff that count people and not calls.
//!
//! A [`ReviewWorkflow`] goes through the states of a
//! [`LegalWorkflow`](super::LegalWorkflow). It is opened for one recorded diff
//! and a fixed set of approvers, each known by the address of a public key
//! ([`address_of`]). An approver signs the [`ApprovalRequest`]; each of them
//! counts once, nobody else counts at all, and a signature is good for this
//! diff and this round of this review only, with these approvers and at least
//! this number of approvals. Sending a frozen change into review again starts a
//! new round without approvals.
//!
//! The approvals are kept with their signatures and are checked again when a
//! stored review is read. That shows who approved what, but whoever can write
//! the stored review can still:
//!
//! - put an older copy in its place, also one of an earlier round that was
//!   approved before the change was frozen,
//! - undo a rejection or a later [`ReviewWorkflow::raise_required`], take
//!   approvals out, or call an approved change enacted,
//! - store another review, with approvers of their own.
//!
//! Where others can write it, keep what [`ReviewWorkflow::request`] and
//! [`ReviewWorkflow::approvals_required`] gave last, and compare.
//!
//! ```
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_crypto::sign::SigningKey;
//! use legalis_diff::blockchain::authorization::address_of;
//! use legalis_diff::blockchain::{DiffRecord, ReviewWorkflow, WorkflowState};
//!
//! let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
//! let mut new = old.clone();
//! new.title = "New title".to_string();
//! let record = DiffRecord::from_diff(&legalis_diff::diff(&old, &new)?, "registrar")?;
//!
//! let counsel = SigningKey::generate(Default::default())?;
//! let judge = SigningKey::generate(Default::default())?;
//! let approvers = [&counsel, &judge].map(|key| address_of(key.public_key()));
//! let mut review = ReviewWorkflow::open("review-2026-17", &record, approvers, 2)?;
//! review.submit_for_review()?;
//!
//! review.approve(&review.request().sign(&counsel)?)?;
//! assert!(review.approve(&review.request().sign(&counsel)?).is_err());
//! review.approve(&review.request().sign(&judge)?)?;
//! assert_eq!(review.state(), WorkflowState::Approved);
//! review.enact()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::authorization::{Authorization, address_of};
use super::contract::{WorkflowState, WorkflowStep, WorkflowTarget};
use super::{Address, DiffRecord};
use crate::crypto_contexts::WORKFLOW_APPROVAL;
use crate::{DiffError, DiffResult};
use legalis_crypto::sign::{PublicKeyId, SigningKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the serialized form of a [`ReviewWorkflow`].
const FORMAT_VERSION: u32 = 1;

/// What an approver signs: that the diff may be enacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    review: String,
    statute_id: String,
    diff_hash: String,
    round: u64,
    approvers: BTreeSet<Address>,
    minimum: u32,
}

impl ApprovalRequest {
    /// The review.
    #[must_use]
    pub fn review(&self) -> &str {
        &self.review
    }

    /// The statute that is changed.
    #[must_use]
    pub fn statute_id(&self) -> &str {
        &self.statute_id
    }

    /// The content hash of the diff ([`DiffRecord::diff_hash`]).
    #[must_use]
    pub fn diff_hash(&self) -> &str {
        &self.diff_hash
    }

    /// The round of the review, counted from 1.
    #[must_use]
    pub fn round(&self) -> u64 {
        self.round
    }

    /// Who can approve.
    pub fn approvers(&self) -> impl Iterator<Item = &Address> {
        self.approvers.iter()
    }

    /// The number of approvals with which the review was opened. More can be
    /// required later, never fewer.
    #[must_use]
    pub fn minimum(&self) -> u32 {
        self.minimum
    }

    /// The numbers as text: canonical JSON has no integers above 2^53.
    fn payload(&self) -> impl Serialize + '_ {
        (
            "approve",
            &self.review,
            &self.statute_id,
            &self.diff_hash,
            self.round.to_string(),
            &self.approvers,
            self.minimum.to_string(),
        )
    }

    /// Signs the request.
    ///
    /// # Errors
    ///
    /// When signing fails.
    pub fn sign(&self, key: &SigningKey) -> DiffResult<Approval> {
        Ok(Approval {
            approver: address_of(key.public_key()),
            authorization: Authorization::sign(WORKFLOW_APPROVAL, &self.payload(), key)?,
            request: self.clone(),
        })
    }
}

/// An [`ApprovalRequest`] signed by an approver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    request: ApprovalRequest,
    approver: Address,
    authorization: Authorization,
}

impl Approval {
    /// What was signed.
    #[must_use]
    pub fn request(&self) -> &ApprovalRequest {
        &self.request
    }

    /// Who signed.
    #[must_use]
    pub fn approver(&self) -> &Address {
        &self.approver
    }

    /// Checks the signature, and returns the key.
    ///
    /// # Errors
    ///
    /// As [`Authorization::verify`].
    pub fn verify(&self) -> DiffResult<PublicKeyId> {
        self.authorization
            .verify(WORKFLOW_APPROVAL, &self.request.payload(), &self.approver)
    }
}

/// The review of one recorded diff by a fixed set of approvers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub struct ReviewWorkflow {
    id: String,
    statute_id: String,
    diff_hash: String,
    approvers: BTreeSet<Address>,
    /// `required` when the review was opened; the approvers sign it.
    minimum: u32,
    required: u32,
    round: u64,
    state: WorkflowState,
    approvals: BTreeMap<Address, Authorization>,
}

impl ReviewWorkflow {
    /// Opens a review of a recorded diff, in the state
    /// [`WorkflowState::Proposed`].
    ///
    /// `id` has to be a name that no other review has: the approvers sign it.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] when `required` is zero or larger than the
    /// number of different approvers, [`DiffError::ChainIntegrity`] when the
    /// record states another hash than the one of its diff.
    pub fn open(
        id: impl Into<String>,
        record: &DiffRecord,
        approvers: impl IntoIterator<Item = Address>,
        required: u32,
    ) -> DiffResult<Self> {
        check_content(record)?;
        let approvers: BTreeSet<Address> = approvers.into_iter().collect();
        check_required(required, &approvers)?;
        Ok(Self {
            id: id.into(),
            statute_id: record.statute_id.clone(),
            diff_hash: record.diff_hash.clone(),
            approvers,
            minimum: required,
            required,
            round: 0,
            state: WorkflowState::Proposed,
            approvals: BTreeMap::new(),
        })
    }

    /// The name of the review.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The present state.
    #[must_use]
    pub fn state(&self) -> WorkflowState {
        self.state
    }

    /// Who can approve.
    pub fn approvers(&self) -> impl Iterator<Item = &Address> {
        self.approvers.iter()
    }

    /// Who approved in this round.
    pub fn approved_by(&self) -> impl Iterator<Item = &Address> {
        self.approvals.keys()
    }

    /// How many approvals are needed.
    #[must_use]
    pub fn approvals_required(&self) -> u32 {
        self.required
    }

    /// What an approver has to sign in this round.
    #[must_use]
    pub fn request(&self) -> ApprovalRequest {
        ApprovalRequest {
            review: self.id.clone(),
            statute_id: self.statute_id.clone(),
            diff_hash: self.diff_hash.clone(),
            round: self.round,
            approvers: self.approvers.clone(),
            minimum: self.minimum,
        }
    }

    /// Checks that this review is about a record.
    pub(super) fn check_record(&self, record: &DiffRecord) -> DiffResult<()> {
        check_content(record)?;
        if record.statute_id != self.statute_id || record.diff_hash != self.diff_hash {
            return Err(DiffError::ContractError(format!(
                "the review '{}' is about another diff than the record",
                self.id
            )));
        }
        Ok(())
    }

    fn enough(&self) -> bool {
        self.approvals.len() >= self.required as usize
    }

    fn refuse<T>(&self, what: &str) -> DiffResult<T> {
        Err(DiffError::ContractError(format!(
            "cannot {what} from {:?}",
            self.state
        )))
    }

    /// Raises the number of approvals that are needed; a smaller number
    /// changes nothing. An approved change that has too few now is under
    /// review again.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] when there are fewer approvers, or the
    /// change is enacted or rejected.
    pub fn raise_required(&mut self, required: u32) -> DiffResult<()> {
        if matches!(self.state, WorkflowState::Enacted | WorkflowState::Rejected) {
            return self.refuse("raise the number of approvals");
        }
        let required = required.max(self.required);
        check_required(required, &self.approvers)?;
        self.required = required;
        if self.state == WorkflowState::Approved && !self.enough() {
            self.state = WorkflowState::UnderReview;
        }
        Ok(())
    }

    /// Moves a proposed or frozen change into review, in a new round without
    /// approvals.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] from another state.
    pub fn submit_for_review(&mut self) -> DiffResult<()> {
        if !matches!(self.state, WorkflowState::Proposed | WorkflowState::Frozen) {
            return self.refuse("submit for review");
        }
        self.round = self
            .round
            .checked_add(1)
            .ok_or_else(|| DiffError::ContractError("rounds used up".to_string()))?;
        self.approvals.clear();
        self.state = WorkflowState::UnderReview;
        Ok(())
    }

    /// Registers the approval of an approver, transitioning to
    /// [`WorkflowState::Approved`] once enough of them approved.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] when the change is not under review, or the
    /// approval is for something else or the second one of the same approver;
    /// [`DiffError::AccessDenied`] when the signer is not an approver;
    /// [`DiffError::AuthenticationFailed`] when the signature is wrong.
    pub fn approve(&mut self, approval: &Approval) -> DiffResult<()> {
        if self.state != WorkflowState::UnderReview {
            return self.refuse("approve");
        }
        if approval.request != self.request() {
            return Err(DiffError::ContractError(format!(
                "the approval is not for round {} of the review '{}'",
                self.round, self.id
            )));
        }
        let approver = &approval.approver;
        if !self.approvers.contains(approver) {
            return Err(DiffError::AccessDenied(format!(
                "{approver} is not an approver of the review '{}'",
                self.id
            )));
        }
        if self.approvals.contains_key(approver) {
            return Err(DiffError::ContractError(format!(
                "{approver} approved already"
            )));
        }
        approval.verify()?;
        self.approvals
            .insert(approver.clone(), approval.authorization.clone());
        if self.enough() {
            self.state = WorkflowState::Approved;
        }
        Ok(())
    }

    /// Enacts an approved change.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] if not approved.
    pub fn enact(&mut self) -> DiffResult<()> {
        if self.state != WorkflowState::Approved || !self.enough() {
            return self.refuse("enact");
        }
        self.state = WorkflowState::Enacted;
        Ok(())
    }

    /// Rejects a change that is proposed, under review or frozen.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] from another state.
    pub fn reject(&mut self) -> DiffResult<()> {
        match self.state {
            WorkflowState::Proposed | WorkflowState::UnderReview | WorkflowState::Frozen => {
                self.state = WorkflowState::Rejected;
                Ok(())
            }
            _ => self.refuse("reject"),
        }
    }

    /// Freezes a change that is neither enacted nor rejected.
    ///
    /// # Errors
    ///
    /// [`DiffError::ContractError`] if already enacted or rejected.
    pub fn freeze(&mut self) -> DiffResult<()> {
        if matches!(self.state, WorkflowState::Enacted | WorkflowState::Rejected) {
            return self.refuse("freeze");
        }
        self.state = WorkflowState::Frozen;
        Ok(())
    }
}

impl WorkflowTarget for ReviewWorkflow {
    fn require_approvals(&mut self, n: u32) -> DiffResult<()> {
        self.raise_required(n)?;
        if self.state == WorkflowState::Proposed {
            self.submit_for_review()?;
        }
        Ok(())
    }

    fn freeze(&mut self) -> DiffResult<()> {
        ReviewWorkflow::freeze(self)
    }

    fn apply_step(&mut self, step: WorkflowStep) -> DiffResult<()> {
        match step {
            WorkflowStep::SubmitForReview => self.submit_for_review(),
            WorkflowStep::Approve => Err(DiffError::ContractError(
                "a contract is not an approver; approvals are signed and given to \
                 ReviewWorkflow::approve"
                    .to_string(),
            )),
            WorkflowStep::Enact => self.enact(),
            WorkflowStep::Reject => self.reject(),
        }
    }
}

fn check_content(record: &DiffRecord) -> DiffResult<()> {
    if record.verify_content()? && record.statute_id == record.diff.statute_id {
        Ok(())
    } else {
        Err(DiffError::ChainIntegrity(
            "the record does not state the hash and the statute of its diff".to_string(),
        ))
    }
}

fn check_required(required: u32, approvers: &BTreeSet<Address>) -> DiffResult<()> {
    if required == 0 || required as usize > approvers.len() {
        return Err(DiffError::ContractError(format!(
            "{required} approvals cannot be required from {} approvers",
            approvers.len()
        )));
    }
    Ok(())
}

/// The serialized form.
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    version: u32,
    id: String,
    statute_id: String,
    diff_hash: String,
    approvers: BTreeSet<Address>,
    /// `required` when the review was opened; the approvers sign it.
    minimum: u32,
    required: u32,
    round: u64,
    state: WorkflowState,
    approvals: BTreeMap<Address, Authorization>,
}

impl From<ReviewWorkflow> for Stored {
    fn from(review: ReviewWorkflow) -> Self {
        Self {
            version: FORMAT_VERSION,
            id: review.id,
            statute_id: review.statute_id,
            diff_hash: review.diff_hash,
            approvers: review.approvers,
            minimum: review.minimum,
            required: review.required,
            round: review.round,
            state: review.state,
            approvals: review.approvals,
        }
    }
}

impl TryFrom<Stored> for ReviewWorkflow {
    type Error = DiffError;

    fn try_from(stored: Stored) -> DiffResult<Self> {
        if stored.version != FORMAT_VERSION {
            return Err(DiffError::SerializationError(format!(
                "unknown version {} of a review",
                stored.version
            )));
        }
        let review = Self {
            id: stored.id,
            statute_id: stored.statute_id,
            diff_hash: stored.diff_hash,
            approvers: stored.approvers,
            minimum: stored.minimum,
            required: stored.required,
            round: stored.round,
            state: stored.state,
            approvals: stored.approvals,
        };
        check_required(review.minimum, &review.approvers)?;
        check_required(review.required, &review.approvers)?;
        if review.required < review.minimum {
            return Err(DiffError::ChainIntegrity(format!(
                "the stored review requires {} approvals, but was opened with {}",
                review.required, review.minimum
            )));
        }
        let request = review.request();
        for (approver, authorization) in &review.approvals {
            if !review.approvers.contains(approver) {
                return Err(DiffError::AccessDenied(format!(
                    "the stored review has the approval of {approver}, who is not an approver"
                )));
            }
            authorization.verify(WORKFLOW_APPROVAL, &request.payload(), approver)?;
        }
        let possible = match review.state {
            WorkflowState::Proposed => review.approvals.is_empty(),
            WorkflowState::UnderReview => !review.enough(),
            WorkflowState::Approved | WorkflowState::Enacted => review.enough(),
            WorkflowState::Frozen | WorkflowState::Rejected => true,
        };
        if !possible {
            return Err(DiffError::ChainIntegrity(format!(
                "the stored review is {:?} with {} of {} approvals",
                review.state,
                review.approvals.len(),
                review.required
            )));
        }
        Ok(review)
    }
}

#[cfg(test)]
mod tests;
