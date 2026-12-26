/// @title __NAME__ - Decentralized Arbitration Contract
/// @notice __NOTICE__
/// @dev Arbitrators register with a stake. Each round of a dispute draws its panel by lot from
/// those who were registered when the round began; a ruling needs more than half of the panel.
/// Who is drawn and does not vote loses the stake to those who did. Votes are public while the
/// others vote, so a panel can copy. The lot depends on a block hash, which the proposer of that
/// block can influence: do not decide about more than a block reward that way.
contract __NAME__ __BASES__{
__USING__    enum Phase { None, Evidence, Voting, Decided, Closed }

    struct Dispute {
        /// @dev Who created the dispute and paid for the first round
        address creator;
__PARTY_FIELDS__        uint256 choices;
        Phase phase;
        /// @dev Number of appeals so far
        uint256 round;
        /// @dev Last block of the phase
        uint256 deadline;
        uint256 ruling;
        bool appealable;
    }

    struct Round {
        address payer;
        uint256 funds;
        uint256 size;
        /// @dev Slots that existed when the round began
        uint256 pool;
        /// @dev The hash of this block decides the lot
        uint256 drawBlock;
        uint256 tries;
        uint256 votes;
        uint256 ruling;
        address[] panel;
        mapping(address => bool) seated;
        mapping(address => bool) hasVoted;
        mapping(uint256 => uint256) tally;
    }

    struct Arbitrator {
        uint256 stake;
        bool active;
        /// @dev Index of the arbitrator's place in the lot
        uint256 slot;
        /// @dev Whether the arbitrator sits on a panel; one panel at a time
        bool seated;
        uint256 casesArbitrated;
    }

    uint256 public constant PANEL_SIZE = __PANEL__;
    /// @notice Stake of an arbitrator__UNIT__
    uint256 public constant MIN_STAKE = __STAKE__;
    /// @notice Length of the evidence phase in blocks; voting__APPEAL_PERIOD__ takes as long
    uint256 public constant EVIDENCE_PERIOD = __EVIDENCE__;
    /// @notice Each appeal goes to a panel of twice the size plus one
    uint256 public constant MAX_APPEALS = __APPEALS__;
    /// @notice The ruling when the panel refuses to decide or finds no majority
    uint256 public constant NO_RULING = __NO_RULING__;
    uint256 private constant TRIES_PER_CALL = 64;

    /// @notice What each member of a panel earns__UNIT__
    uint256 public immutable feePerArbitrator;
__MONEY_STATE__
    uint256 public disputeCount;
    mapping(uint256 => Dispute) public disputes;
    mapping(uint256 => mapping(uint256 => Round)) private _rounds;

    mapping(address => Arbitrator) public arbitrators;
    /// @notice Everybody who ever registered, once for each registration
    address[] public slots;
    uint256 public arbitratorCount;

    /// @notice What can be paid out to an account
    mapping(address => uint256) public credits;

    event ArbitratorRegistered(address indexed arbitrator);
    event ArbitratorLeft(address indexed arbitrator, bool forfeited);
    event ArbitratorDrawn(uint256 indexed disputeId, uint256 indexed round, address indexed arbitrator);
    event DrawPostponed(uint256 indexed disputeId, uint256 drawBlock);
    event VotingStarted(uint256 indexed disputeId, uint256 indexed round, uint256 deadline);
    event VoteCast(uint256 indexed disputeId, address indexed arbitrator, uint256 ruling);
    event RoundDecided(uint256 indexed disputeId, uint256 indexed round, uint256 ruling, bool majority);
    event DisputeRuled(uint256 indexed disputeId, uint256 ruling);
__EVENTS__
    constructor(__CONSTRUCTOR__) {
__SETUP__        feePerArbitrator = fee;
    }

    // Arbitrators

    /// @notice Register as arbitrator with the stake
    function registerArbitrator() external __PAYABLE__{
        require(!arbitrators[msg.sender].active, "Already registered");
        _take(MIN_STAKE);
        Arbitrator storage arbitrator = arbitrators[msg.sender];
        arbitrator.stake = MIN_STAKE;
        arbitrator.active = true;
        arbitrator.slot = slots.length;
        slots.push(msg.sender);
        arbitratorCount += 1;
        emit ArbitratorRegistered(msg.sender);
    }

    /// @notice Leave and get the stake back; not while sitting on a panel
    function leave() external {
        require(arbitrators[msg.sender].active, "Not registered");
        require(!arbitrators[msg.sender].seated, "On a panel");
        credits[msg.sender] += _remove(msg.sender);
        emit ArbitratorLeft(msg.sender, false);
    }

    /// @notice Pay out what an account has earned or got back
    function withdraw(address account) external {
        uint256 amount = credits[account];
        require(amount > 0, "Nothing to withdraw");
        credits[account] = 0;
        _pay(account, amount);
    }

    // Disputes

__CREATE__
    /// @notice Draw the panel once the evidence phase is over; anyone can call this, and has to
    /// call it again until voting starts
    function draw(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.phase == Phase.Evidence, "Not in evidence phase");
        uint256 number = dispute.round;
        Round storage round = _rounds[disputeId][number];
        require(block.number > round.drawBlock, "Evidence period not ended");
        bytes32 seed = blockhash(round.drawBlock);
        if (seed == bytes32(0)) {
            // The chain keeps 256 hashes: nobody can know that of the present block yet.
            round.drawBlock = block.number;
            emit DrawPostponed(disputeId, block.number);
            return;
        }
        uint256 last = round.tries + TRIES_PER_CALL;
        // An arbitrator who could sit is missed so often with a probability below 10^-8.
        uint256 limit = 20 * round.pool;
        while (round.panel.length < round.size && round.tries < last && round.tries < limit) {
            uint256 slot = uint256(keccak256(abi.encode(seed, disputeId, number, round.tries))) % round.pool;
            round.tries += 1;
            address candidate = slots[slot];
            if (_canSit(disputeId, number, candidate, slot)) {
                arbitrators[candidate].seated = true;
                round.seated[candidate] = true;
                round.panel.push(candidate);
                emit ArbitratorDrawn(disputeId, number, candidate);
            }
        }
        if (round.panel.length == round.size) {
            dispute.phase = Phase.Voting;
            dispute.deadline = block.number + EVIDENCE_PERIOD;
            emit VotingStarted(disputeId, number, dispute.deadline);
        } else if (round.tries >= limit) {
            // Too few arbitrators are left: they go home, the payer gets the money back.
            for (uint256 i = 0; i < round.panel.length; i++) {
                arbitrators[round.panel[i]].seated = false;
            }
            credits[round.payer] += round.funds;
            round.funds = 0;
            // The ruling of the round before stands.
            uint256 ruling = number == 0 ? NO_RULING : _rounds[disputeId][number - 1].ruling;
            _decide(disputeId, ruling, false, false);
        }
    }

    function _canSit(uint256 disputeId, uint256 number, address candidate, uint256 slot)
        private view returns (bool)
    {
        Arbitrator storage arbitrator = arbitrators[candidate];
        if (!arbitrator.active || arbitrator.seated || arbitrator.slot != slot) return false;
        if (_isParty(disputeId, candidate)) return false;
        for (uint256 i = 0; i < number; i++) {
            if (_rounds[disputeId][i].seated[candidate]) return false;
        }
        return true;
    }

    /// @notice Cast the vote of a member of the panel, once
    function vote(uint256 disputeId, uint256 ruling) external {
        Dispute storage dispute = disputes[disputeId];
        Round storage round = _rounds[disputeId][dispute.round];
        require(dispute.phase == Phase.Voting && block.number <= dispute.deadline, "Not in voting phase");
        require(round.seated[msg.sender], "Not on the panel");
        require(!round.hasVoted[msg.sender], "Already voted");
        require(ruling >= NO_RULING && ruling - NO_RULING <= dispute.choices, "Invalid ruling");
        round.hasVoted[msg.sender] = true;
        round.tally[ruling] += 1;
        round.votes += 1;
        emit VoteCast(disputeId, msg.sender, ruling);
    }

    /// @notice Count the votes when all are cast or the time is over; anyone can call this
    function closeVoting(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        Round storage round = _rounds[disputeId][dispute.round];
        require(dispute.phase == Phase.Voting, "Not in voting phase");
        require(round.votes == round.size || block.number > dispute.deadline, "Voting not ended");

        uint256 ruling = NO_RULING;
        bool majority = false;
        for (uint256 i = NO_RULING; i <= NO_RULING + dispute.choices; i++) {
            if (2 * round.tally[i] > round.size) {
                ruling = i;
                majority = true;
                break;
            }
        }
        _settle(round);
        _decide(disputeId, ruling, majority, dispute.round < MAX_APPEALS);
    }

    /// @dev Those who voted share the fees and the stakes of those who did not
    function _settle(Round storage round) private {
        uint256 funds = round.funds;
        for (uint256 i = 0; i < round.panel.length; i++) {
            address member = round.panel[i];
            arbitrators[member].seated = false;
            if (round.hasVoted[member]) {
                arbitrators[member].casesArbitrated += 1;
            } else {
                funds += _remove(member);
                emit ArbitratorLeft(member, true);
            }
        }
        round.funds = 0;
        if (round.votes == 0) {
            credits[round.payer] += funds;
            return;
        }
        uint256 share = funds / round.votes;
        for (uint256 i = 0; i < round.panel.length; i++) {
            if (round.hasVoted[round.panel[i]]) {
                credits[round.panel[i]] += share;
            }
        }
        credits[round.payer] += funds - share * round.votes;
    }

    function _remove(address member) private returns (uint256 stake) {
        stake = arbitrators[member].stake;
        arbitrators[member].stake = 0;
        arbitrators[member].active = false;
        arbitratorCount -= 1;
    }

    function _decide(uint256 disputeId, uint256 result, bool majority, bool appealable) private {
        Dispute storage dispute = disputes[disputeId];
        _rounds[disputeId][dispute.round].ruling = result;
        dispute.phase = Phase.Decided;
        dispute.ruling = result;
        dispute.appealable = appealable;
        dispute.deadline = appealable ? block.number + EVIDENCE_PERIOD : block.number;
        emit RoundDecided(disputeId, dispute.round, result, majority);
__APPEAL_POSSIBLE__    }

    /// @notice Make the ruling final when no appeal is possible any more; anyone can call this
__EXECUTE_NOTE__    function executeRuling(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.phase == Phase.Decided, "Not decided yet");
        require(!dispute.appealable || block.number > dispute.deadline, "Appeal still possible");
        dispute.phase = Phase.Closed;
        dispute.appealable = false;
        emit DisputeRuled(disputeId, dispute.ruling);
__EXECUTE__    }
__APPEAL__
    /// @notice The panel of a round and the votes that a ruling got in it
    function roundOf(uint256 disputeId, uint256 number, uint256 ruling)
        external view returns (address[] memory panel, uint256 tally, uint256 votes)
    {
        Round storage round = _rounds[disputeId][number];
        return (round.panel, round.tally[ruling], round.votes);
    }

    /// @notice Whether a member of the panel has voted
    function hasVoted(uint256 disputeId, uint256 number, address member) external view returns (bool) {
        return _rounds[disputeId][number].hasVoted[member];
    }

    function _open(uint256 choices) private returns (uint256 disputeId) {
        require(choices > 1 && choices <= 32, "Invalid number of rulings");
        disputeId = disputeCount++;
        Dispute storage dispute = disputes[disputeId];
        dispute.creator = msg.sender;
        dispute.choices = choices;
        dispute.ruling = NO_RULING;
        _startRound(disputeId, 0, PANEL_SIZE);
    }

    function _startRound(uint256 disputeId, uint256 number, uint256 size) private {
        require(arbitratorCount >= size, "Not enough arbitrators");
        _take(size * feePerArbitrator);
        Dispute storage dispute = disputes[disputeId];
        dispute.phase = Phase.Evidence;
        dispute.round = number;
        dispute.appealable = false;
        dispute.deadline = block.number + EVIDENCE_PERIOD;
        Round storage round = _rounds[disputeId][number];
        round.payer = msg.sender;
        round.funds = size * feePerArbitrator;
        round.size = size;
        round.pool = slots.length;
        round.drawBlock = dispute.deadline;
    }

__MONEY__}
