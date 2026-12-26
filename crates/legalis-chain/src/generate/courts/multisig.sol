/// @title __NAME__ - Arbitration by Named Arbitrators
/// @notice __PANEL__ arbitrators named at deployment decide disputes; more than half must agree
/// @dev They have no stake here: the parties have to trust whom the deployer named. Votes are
/// public while the others vote
contract __NAME__ {
    enum Phase { None, Evidence, Voting, Decided, Closed }

    struct Dispute {
        address claimant;
        address respondent;
        bytes32 disputeHash;
        Phase phase;
        /// @dev Number of appeals so far
        uint256 round;
        /// @dev Last block before voting starts
        uint256 evidenceDeadline;
        /// @dev Last block of the phase
        uint256 deadline;
        uint256 ruling;
    }

    uint256 public constant PANEL_SIZE = __PANEL__;
    /// @notice Length of the evidence phase in blocks; voting__APPEAL_PERIOD__ takes as long
    uint256 public constant EVIDENCE_PERIOD = __EVIDENCE__;
    uint256 public constant MAX_APPEALS = __APPEALS__;

    address[] public arbitratorList;
    mapping(address => bool) public isArbitrator;

    uint256 public disputeCount;
    mapping(uint256 => Dispute) public disputes;
    /// @notice Dispute, round, ruling: number of votes
    mapping(uint256 => mapping(uint256 => mapping(uint256 => uint256))) public tally;
    /// @notice Dispute, round: number of votes
    mapping(uint256 => mapping(uint256 => uint256)) public voteCount;
    mapping(uint256 => mapping(uint256 => mapping(address => bool))) public hasVoted;

    event DisputeCreated(
        uint256 indexed disputeId,
        address indexed claimant,
        address indexed respondent,
        bytes32 disputeHash
    );
    event EvidenceSubmitted(uint256 indexed disputeId, address indexed party, bytes32 evidenceHash);
    event VoteCast(uint256 indexed disputeId, address indexed arbitrator, uint256 ruling);
    event RoundDecided(uint256 indexed disputeId, uint256 indexed round, uint256 ruling, bool majority);
    event DisputeRuled(uint256 indexed disputeId, uint256 ruling);
__EVENTS__
    constructor(address[] memory arbitrators) {
        require(arbitrators.length == PANEL_SIZE, "Wrong number of arbitrators");
        for (uint256 i = 0; i < arbitrators.length; i++) {
            require(arbitrators[i] != address(0) && !isArbitrator[arbitrators[i]], "Invalid arbitrator");
            isArbitrator[arbitrators[i]] = true;
        }
        arbitratorList = arbitrators;
    }

    /// @notice Create a dispute
    /// @dev Rulings: 0 none, 1 for the claimant, 2 for the respondent
    /// @param disputeHash Hash of what the dispute is about
    function createDispute(address respondent, bytes32 disputeHash) external returns (uint256 disputeId) {
        require(respondent != address(0) && respondent != msg.sender, "Invalid respondent");
        require(!isArbitrator[msg.sender] && !isArbitrator[respondent], "A party is an arbitrator");
        disputeId = disputeCount++;
        Dispute storage dispute = disputes[disputeId];
        dispute.claimant = msg.sender;
        dispute.respondent = respondent;
        dispute.disputeHash = disputeHash;
        _startRound(dispute, 0);
        emit DisputeCreated(disputeId, msg.sender, respondent, disputeHash);
    }

    function _startRound(Dispute storage dispute, uint256 number) private {
        dispute.phase = Phase.Evidence;
        dispute.round = number;
        dispute.evidenceDeadline = block.number + EVIDENCE_PERIOD;
        dispute.deadline = dispute.evidenceDeadline + EVIDENCE_PERIOD;
    }

    /// @notice Submit evidence, by its hash
    function submitEvidence(uint256 disputeId, bytes32 evidenceHash) external {
        Dispute storage dispute = disputes[disputeId];
        require(
            dispute.phase == Phase.Evidence && block.number <= dispute.evidenceDeadline,
            "Not in evidence phase"
        );
        require(msg.sender == dispute.claimant || msg.sender == dispute.respondent, "Not a party");
        emit EvidenceSubmitted(disputeId, msg.sender, evidenceHash);
    }

    /// @notice Cast the vote of an arbitrator, once in each round
    function vote(uint256 disputeId, uint256 ruling) external {
        Dispute storage dispute = disputes[disputeId];
        uint256 round = dispute.round;
        require(isArbitrator[msg.sender], "Not an arbitrator");
        require(
            (dispute.phase == Phase.Evidence || dispute.phase == Phase.Voting)
                && block.number > dispute.evidenceDeadline && block.number <= dispute.deadline,
            "Not in voting phase"
        );
        require(!hasVoted[disputeId][round][msg.sender], "Already voted");
        require(ruling <= 2, "Invalid ruling");
        dispute.phase = Phase.Voting;
        hasVoted[disputeId][round][msg.sender] = true;
        tally[disputeId][round][ruling] += 1;
        voteCount[disputeId][round] += 1;
        emit VoteCast(disputeId, msg.sender, ruling);
    }

    /// @notice Count the votes when all are cast or the time is over; anyone can call this
    function closeVoting(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        uint256 round = dispute.round;
        require(dispute.phase == Phase.Evidence || dispute.phase == Phase.Voting, "Not in voting phase");
        require(
            voteCount[disputeId][round] == PANEL_SIZE || block.number > dispute.deadline,
            "Voting not ended"
        );
        dispute.ruling = 0;
        bool majority = false;
        for (uint256 i = 0; i <= 2; i++) {
            if (2 * tally[disputeId][round][i] > PANEL_SIZE) {
                dispute.ruling = i;
                majority = true;
            }
        }
        dispute.phase = Phase.Decided;
        dispute.deadline = block.number + EVIDENCE_PERIOD;
        emit RoundDecided(disputeId, round, dispute.ruling, majority);
    }
__APPEAL__
    /// @notice Make the ruling final when no appeal is possible any more; anyone can call this
    function executeRuling(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.phase == Phase.Decided, "Not decided yet");
        require(dispute.round == MAX_APPEALS || block.number > dispute.deadline, "Appeal still possible");
        dispute.phase = Phase.Closed;
        emit DisputeRuled(disputeId, dispute.ruling);
    }
}
