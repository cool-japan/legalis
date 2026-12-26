# @version ^0.3.0
# @title __NAME__
# @notice Dispute resolution for __TYPE_COMMENT__: a model proposes, a person has the last word
# @dev The model runs off-chain; its oracle sends the decision and the hash of the evidence
# that it was made from. __RULES__

enum DisputeStatus:
    OPEN
    RESOLVED
    APPEALED
    ESCALATED
    CLOSED

struct Dispute:
    plaintiff: address
    defendant: address
    status: DisputeStatus
    evidence_deadline: uint256
    ai_confidence: uint8
    ai_decision: Bytes[1024]
    decided_at: uint256
    evidence_hash: bytes32
    final_decision: Bytes[1024]

RESOLUTION_THRESHOLD: public(constant(uint8)) = __THRESHOLD__
ALLOW_APPEAL: public(constant(bool)) = __ALLOW_APPEAL__
# Seven days
APPEAL_PERIOD: public(constant(uint256)) = 604800
# Seven days for evidence; the model decides afterwards, so that no party can hold it up
EVIDENCE_PERIOD: public(constant(uint256)) = 604800
# Number of kinds of evidence: __KINDS__
EVIDENCE_KINDS: public(constant(uint256)) = __KIND_COUNT__

dispute_type: public(String[64])
model_oracle: public(immutable(address))
# Decides what the model leaves open and what a party appeals against
human_arbitrator: public(immutable(address))
disputes: public(HashMap[bytes32, Dispute])
dispute_count: public(uint256)

event DisputeCreated:
    dispute_id: indexed(bytes32)
    plaintiff: address
    defendant: address

event EvidenceSubmitted:
    dispute_id: indexed(bytes32)
    submitter: address
    kind: uint256
    evidence_data: Bytes[4096]

event AIResolution:
    dispute_id: indexed(bytes32)
    confidence: uint8
    decision: Bytes[1024]

event DisputeAppealed:
    dispute_id: indexed(bytes32)
    appellant: address

event DisputeEscalated:
    dispute_id: indexed(bytes32)

event DisputeClosed:
    dispute_id: indexed(bytes32)
    decision: Bytes[1024]

@external
def __init__(__PARAMETERS__):
    first_oracle: address = __ORACLE__
    arbitrator: address = __ARBITRATOR__
    assert first_oracle != empty(address), "Oracle required"
    assert arbitrator != empty(address), "Arbitrator required"
    model_oracle = first_oracle
    human_arbitrator = arbitrator
    self.dispute_type = "__TYPE__"

@internal
@view
def _is_party(dispute_id: bytes32, account: address) -> bool:
    return account == self.disputes[dispute_id].plaintiff or account == self.disputes[dispute_id].defendant

@external
def create_dispute(defendant: address) -> bytes32:
    assert defendant != empty(address) and defendant != msg.sender, "Invalid defendant"
    dispute_id: bytes32 = keccak256(_abi_encode(chain.id, self, self.dispute_count))
    self.dispute_count += 1
    self.disputes[dispute_id].plaintiff = msg.sender
    self.disputes[dispute_id].defendant = defendant
    self.disputes[dispute_id].status = DisputeStatus.OPEN
    self.disputes[dispute_id].evidence_deadline = block.timestamp + EVIDENCE_PERIOD
    log DisputeCreated(dispute_id, msg.sender, defendant)
    return dispute_id

@external
def submit_evidence(dispute_id: bytes32, kind: uint256, evidence_data: Bytes[4096]):
    """Submit evidence until the evidence deadline"""
    assert self.disputes[dispute_id].status == DisputeStatus.OPEN, "Dispute not open"
    assert block.timestamp <= self.disputes[dispute_id].evidence_deadline, "Evidence period ended"
    assert self._is_party(dispute_id, msg.sender), "Not a party to dispute"
    assert kind < EVIDENCE_KINDS, "Unknown kind of evidence"
    self.disputes[dispute_id].evidence_hash = keccak256(
        _abi_encode(self.disputes[dispute_id].evidence_hash, msg.sender, kind, keccak256(evidence_data))
    )
    log EvidenceSubmitted(dispute_id, msg.sender, kind, evidence_data)

@external
def resolve_with_ai(dispute_id: bytes32, confidence: uint8, decision: Bytes[1024], evidence_hash: bytes32):
    """The oracle records the decision of the model, with a confidence of 0 to 100"""
    assert msg.sender == model_oracle, "Not authorized"
    assert self.disputes[dispute_id].status == DisputeStatus.OPEN, "Dispute not open"
    assert block.timestamp > self.disputes[dispute_id].evidence_deadline, "Evidence period not ended"
    assert confidence <= 100, "Invalid confidence"
    assert evidence_hash == self.disputes[dispute_id].evidence_hash, "Other evidence"

    self.disputes[dispute_id].ai_confidence = confidence
    self.disputes[dispute_id].ai_decision = decision
    self.disputes[dispute_id].decided_at = block.timestamp
    log AIResolution(dispute_id, confidence, decision)
    if confidence >= RESOLUTION_THRESHOLD:
        self.disputes[dispute_id].status = DisputeStatus.RESOLVED
    else:
        self.disputes[dispute_id].status = DisputeStatus.ESCALATED
        log DisputeEscalated(dispute_id)

@external
def appeal_dispute(dispute_id: bytes32):
    """A party takes a decision of the model to the human arbitrator"""
    assert ALLOW_APPEAL, "Appeals not allowed"
    assert self.disputes[dispute_id].status == DisputeStatus.RESOLVED, "Not resolved"
    assert block.timestamp <= self.disputes[dispute_id].decided_at + APPEAL_PERIOD, "Too late"
    assert self._is_party(dispute_id, msg.sender), "Not a party to dispute"
    self.disputes[dispute_id].status = DisputeStatus.APPEALED
    log DisputeAppealed(dispute_id, msg.sender)

@external
def decide(dispute_id: bytes32, decision: Bytes[1024]):
    """The human arbitrator decides an escalated or appealed dispute"""
    assert msg.sender == human_arbitrator, "Not authorized"
    status: DisputeStatus = self.disputes[dispute_id].status
    assert status == DisputeStatus.ESCALATED or status == DisputeStatus.APPEALED, "Nothing to decide"
    self.disputes[dispute_id].status = DisputeStatus.CLOSED
    self.disputes[dispute_id].final_decision = decision
    log DisputeClosed(dispute_id, decision)

@external
@view
def is_final(dispute_id: bytes32) -> bool:
    """Whether the decision cannot change any more"""
    status: DisputeStatus = self.disputes[dispute_id].status
    if status == DisputeStatus.CLOSED:
        return True
    if status != DisputeStatus.RESOLVED:
        return False
    return not ALLOW_APPEAL or block.timestamp > self.disputes[dispute_id].decided_at + APPEAL_PERIOD
