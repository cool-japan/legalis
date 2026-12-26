/// @title __NAME__
/// @notice Dispute resolution for __TYPE_COMMENT__: a model proposes, a person has the last word
/// @dev The model runs off-chain. A registered signer signs its decision together with the
/// evidence it was made from. __RULES__
contract __NAME__ is AttestedStatements {
    string public disputeType = "__TYPE__";
    /// @notice Confidence in percent from which a decision of the model stands
    uint8 public constant RESOLUTION_THRESHOLD = __THRESHOLD__;
    bool public constant ALLOW_APPEAL = __ALLOW_APPEAL__;
    uint256 public constant APPEAL_PERIOD = 7 days;
    /// @notice Time for evidence; the model decides afterwards, so that no party can hold it up
    uint256 public constant EVIDENCE_PERIOD = 7 days;
    /// @notice Number of kinds of evidence: __KINDS__
    uint256 public constant EVIDENCE_KINDS = __KIND_COUNT__;

    /// @notice Decides what the model leaves open and what a party appeals against
    address public immutable humanArbitrator;

    enum DisputeStatus { None, Open, Resolved, Appealed, Escalated, Closed }

    struct Dispute {
        address plaintiff;
        address defendant;
        string description;
        DisputeStatus status;
        uint256 evidenceDeadline;
        uint8 aiConfidence;
        bytes aiDecision;
        /// @dev When the model's decision was recorded
        uint256 decidedAt;
        /// @dev Hash chain over all evidence in its order
        bytes32 evidenceHash;
        bytes finalDecision;
    }

    mapping(bytes32 => Dispute) public disputes;
    uint256 public disputeCount;

__DECLARATION__
    event DisputeCreated(bytes32 indexed disputeId, address plaintiff, address defendant);
    event EvidenceSubmitted(bytes32 indexed disputeId, address submitter, uint256 kind, bytes evidenceData);
    event AIResolution(bytes32 indexed disputeId, uint8 confidence, bytes decision);
    event DisputeAppealed(bytes32 indexed disputeId, address appellant);
    event DisputeEscalated(bytes32 indexed disputeId);
    event DisputeClosed(bytes32 indexed disputeId, bytes decision);

    constructor(__PARAMETERS__) __INITIALIZER__ {
        address arbitrator = __ARBITRATOR__;
        require(arbitrator != address(0), "Arbitrator required");
        humanArbitrator = arbitrator;
    }

    /// @notice Create a new dispute
    function createDispute(address defendant, string calldata description)
        external returns (bytes32 disputeId)
    {
        require(defendant != address(0) && defendant != msg.sender, "Invalid defendant");
        disputeId = keccak256(abi.encode(block.chainid, address(this), disputeCount++));
        Dispute storage dispute = disputes[disputeId];
        dispute.plaintiff = msg.sender;
        dispute.defendant = defendant;
        dispute.description = description;
        dispute.status = DisputeStatus.Open;
        dispute.evidenceDeadline = block.timestamp + EVIDENCE_PERIOD;
        emit DisputeCreated(disputeId, msg.sender, defendant);
    }

    /// @notice Submit evidence until evidenceDeadline
    function submitEvidence(bytes32 disputeId, uint256 kind, bytes calldata evidenceData) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.status == DisputeStatus.Open, "Dispute not open");
        require(block.timestamp <= dispute.evidenceDeadline, "Evidence period ended");
        require(_isParty(dispute), "Not a party to dispute");
        require(kind < EVIDENCE_KINDS, "Unknown kind of evidence");
        dispute.evidenceHash = keccak256(
            abi.encode(dispute.evidenceHash, msg.sender, kind, keccak256(evidenceData))
        );
        emit EvidenceSubmitted(disputeId, msg.sender, kind, evidenceData);
    }

    /// @notice Record the signed decision of the model about all evidence
    /// @param confidence Confidence of the model (0 to 100)
    function resolveWithAI(
        bytes32 disputeId,
        uint8 confidence,
        bytes calldata decision,
        uint256 deadline,
        bytes calldata signature
    ) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.status == DisputeStatus.Open, "Dispute not open");
        require(block.timestamp > dispute.evidenceDeadline, "Evidence period not ended");
        require(confidence <= 100, "Invalid confidence");
__REQUIRE__
        dispute.aiConfidence = confidence;
        dispute.aiDecision = decision;
        dispute.decidedAt = block.timestamp;
        emit AIResolution(disputeId, confidence, decision);
        if (confidence >= RESOLUTION_THRESHOLD) {
            dispute.status = DisputeStatus.Resolved;
        } else {
            dispute.status = DisputeStatus.Escalated;
            emit DisputeEscalated(disputeId);
        }
    }

    /// @notice A party takes a decision of the model to the human arbitrator
    function appealDispute(bytes32 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(ALLOW_APPEAL, "Appeals not allowed");
        require(dispute.status == DisputeStatus.Resolved, "Not resolved");
        require(block.timestamp <= dispute.decidedAt + APPEAL_PERIOD, "Too late");
        require(_isParty(dispute), "Not a party to dispute");
        dispute.status = DisputeStatus.Appealed;
        emit DisputeAppealed(disputeId, msg.sender);
    }

    /// @notice The human arbitrator decides an escalated or appealed dispute
    function decide(bytes32 disputeId, bytes calldata decision) external {
        Dispute storage dispute = disputes[disputeId];
        require(msg.sender == humanArbitrator, "Not authorized");
        require(
            dispute.status == DisputeStatus.Escalated || dispute.status == DisputeStatus.Appealed,
            "Nothing to decide"
        );
        dispute.status = DisputeStatus.Closed;
        dispute.finalDecision = decision;
        emit DisputeClosed(disputeId, decision);
    }

    /// @notice Whether the decision cannot change any more
    function isFinal(bytes32 disputeId) external view returns (bool) {
        Dispute storage dispute = disputes[disputeId];
        if (dispute.status == DisputeStatus.Closed) return true;
        return dispute.status == DisputeStatus.Resolved
            && (!ALLOW_APPEAL || block.timestamp > dispute.decidedAt + APPEAL_PERIOD);
    }

    function _isParty(Dispute storage dispute) private view returns (bool) {
        return msg.sender == dispute.plaintiff || msg.sender == dispute.defendant;
    }
}
