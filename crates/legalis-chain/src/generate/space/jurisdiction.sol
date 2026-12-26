/// @title __NAME__
/// @notice Jurisdictions on several celestial bodies, and which of them decides a dispute
/// @dev Conflicts: __METHOD__
contract __NAME__ {
    enum CelestialBody { Earth, Moon, Mars, Orbital, Asteroid, Other }

    struct Jurisdiction {
        string name;
        CelestialBody body;
        /// @dev The name of another celestial body
        string bodyName;
        string legalFramework;
        string[] laws;
        /// @dev Who acts for it, 0 as long as nobody is named
        address authority;
        bool active;
    }

    struct Dispute {
        bytes32 matter;
        uint256[] parties;
        /// @dev The jurisdiction that decides, once `resolved`
        uint256 competent;
        bool resolved;
//[vote
        uint256 votesUntil;
//vote]
    }

    address public immutable owner;
//[arbitration
    /// @notice Who decides between jurisdictions
    address public immutable arbitrator;
//arbitration]
    /// @notice Decides when the method does not lead to one
    string public constant DEFAULT_JURISDICTION = "__DEFAULT__";
    /// @notice Whether all parties to a dispute enforce the decision, or only the competent one
    bool public constant CROSS_ENFORCEMENT = __CROSS__;
    uint256 public constant MAX_JURISDICTIONS = 256;

    Jurisdiction[] private jurisdictions;
    /// @dev Place plus 1, by the hash of the name
    mapping(bytes32 => uint256) private places;
    Dispute[] private disputes;
//[vote
    /// @notice Seconds for the votes about a dispute
    uint256 public constant VOTING_PERIOD = 30 days;
    /// @notice Votes for a party
    mapping(uint256 => mapping(uint256 => uint256)) public votes;
    mapping(uint256 => mapping(uint256 => bool)) public hasVoted;

    event VoteCast(uint256 indexed disputeId, uint256 indexed voter, uint256 party);
//vote]

    event JurisdictionAdded(uint256 indexed jurisdictionId, string name);
    event JurisdictionActiveSet(uint256 indexed jurisdictionId, bool active);
    event AuthoritySet(uint256 indexed jurisdictionId, address authority);
    event DisputeFiled(uint256 indexed disputeId, uint256 indexed filedBy, bytes32 matter);
    event DisputeResolved(uint256 indexed disputeId, uint256 indexed jurisdictionId, string jurisdiction);
    event DecisionEnforced(uint256 indexed disputeId, uint256 indexed jurisdictionId, bytes32 actHash);

    modifier onlyOwner() {
        require(msg.sender == owner, "Not authorized");
        _;
    }

    constructor(__PARAMETERS__) {
        owner = msg.sender;
//[arbitration
        require(firstArbitrator != address(0), "Arbitrator required");
        arbitrator = firstArbitrator;
//arbitration]
__SETUP__    }

    /// @notice Let another jurisdiction take part
    /// @param bodyName The name of another celestial body, empty for the five known ones
    function addJurisdiction(
        string calldata name,
        CelestialBody body,
        string calldata bodyName,
        string calldata legalFramework,
        string[] calldata laws
    ) external onlyOwner returns (uint256) {
        return _add(name, body, bodyName, legalFramework, laws);
    }

    /// @notice Name who acts for a jurisdiction
    function setAuthority(uint256 jurisdictionId, address authority) external onlyOwner {
        require(jurisdictionId < jurisdictions.length, "Unknown jurisdiction");
        jurisdictions[jurisdictionId].authority = authority;
        emit AuthoritySet(jurisdictionId, authority);
    }

    /// @notice Let a jurisdiction take part in new disputes, or not. The default one always does
    function setActive(uint256 jurisdictionId, bool active) external onlyOwner {
        require(jurisdictionId < jurisdictions.length, "Unknown jurisdiction");
        require(active || jurisdictionId != idOf(DEFAULT_JURISDICTION), "The default stays active");
        jurisdictions[jurisdictionId].active = active;
        emit JurisdictionActiveSet(jurisdictionId, active);
    }

    /// @notice File a dispute about which jurisdiction decides a matter
    /// @param filedBy The jurisdiction of the caller, one of the parties
    /// @param parties The jurisdictions that claim the matter
    /// @param matter Hash of the description
    function fileDispute(uint256 filedBy, uint256[] calldata parties, bytes32 matter)
        external
        returns (uint256 disputeId)
    {
        require(parties.length > 1 && parties.length <= 32, "Invalid parties");
        _requireAuthority(filedBy);
        bool takesPart = false;
        for (uint256 i = 0; i < parties.length; i++) {
            require(parties[i] < jurisdictions.length, "Unknown jurisdiction");
            require(jurisdictions[parties[i]].active, "Jurisdiction not active");
            // Their order leaves no room for one that is there twice.
            require(i == 0 || parties[i] > parties[i - 1], "Parties not sorted");
            takesPart = takesPart || parties[i] == filedBy;
        }
        require(takesPart, "Not a party");
        disputeId = disputes.length;
        Dispute storage dispute = disputes.push();
        dispute.matter = matter;
        dispute.parties = parties;
        emit DisputeFiled(disputeId, filedBy, matter);
//[first
        // Who files first is the first to deal with the matter.
        _resolve(disputeId, filedBy);
//first]
//[hierarchy
        // Earth comes first, then the bodies in the order of CelestialBody; between two on the same
        // body the one that joined first.
        uint256 best = parties[0];
        for (uint256 i = 1; i < parties.length; i++) {
            if (jurisdictions[parties[i]].body < jurisdictions[best].body) {
                best = parties[i];
            }
        }
        _resolve(disputeId, best);
//hierarchy]
//[vote
        dispute.votesUntil = block.timestamp + VOTING_PERIOD;
//vote]
    }

//[vote
    /// @notice Vote for the party that shall decide. Every active jurisdiction has one vote
    function castVote(uint256 disputeId, uint256 voter, uint256 party) external {
        Dispute storage dispute = _open(disputeId);
        require(block.timestamp <= dispute.votesUntil, "Voting is over");
        _requireAuthority(voter);
        require(_isParty(dispute, party), "Not a party");
        require(!hasVoted[disputeId][voter], "Already voted");
        hasVoted[disputeId][voter] = true;
        votes[disputeId][party]++;
        emit VoteCast(disputeId, voter, party);
    }

    /// @notice Count the votes when the voting is over
    /// @dev Without more than half of the votes for one party the default jurisdiction decides
    function closeVoting(uint256 disputeId) external {
        Dispute storage dispute = _open(disputeId);
        require(block.timestamp > dispute.votesUntil, "Voting not over");
        uint256 cast = 0;
        uint256 best = dispute.parties[0];
        for (uint256 i = 0; i < dispute.parties.length; i++) {
            uint256 party = dispute.parties[i];
            cast += votes[disputeId][party];
            if (votes[disputeId][party] > votes[disputeId][best]) {
                best = party;
            }
        }
        _resolve(
            disputeId, votes[disputeId][best] * 2 > cast ? best : idOf(DEFAULT_JURISDICTION)
        );
    }

//vote]
//[arbitration
    /// @notice Decide which party is competent
    function decideDispute(uint256 disputeId, uint256 party) external {
        require(msg.sender == arbitrator, "Only the arbitrator");
        require(_isParty(_open(disputeId), party), "Not a party");
        _resolve(disputeId, party);
    }

//arbitration]
    /// @notice Record that a jurisdiction has enforced the decision
    /// @param actHash Hash of the act
    function enforceDecision(uint256 disputeId, uint256 jurisdictionId, bytes32 actHash) external {
        _requireAuthority(jurisdictionId);
        require(isEnforceable(disputeId, jurisdictionId), "Not enforceable there");
        emit DecisionEnforced(disputeId, jurisdictionId, actHash);
    }

    /// @notice Whether the decision about a dispute is to be enforced in a jurisdiction
    function isEnforceable(uint256 disputeId, uint256 jurisdictionId) public view returns (bool) {
        require(disputeId < disputes.length, "Unknown dispute");
        Dispute storage dispute = disputes[disputeId];
        if (!dispute.resolved) return false;
        if (jurisdictionId == dispute.competent) return true;
        return CROSS_ENFORCEMENT && _isParty(dispute, jurisdictionId);
    }

    function getDispute(uint256 disputeId)
        external
        view
        returns (bytes32 matter, uint256[] memory parties, bool resolved, uint256 competent)
    {
        require(disputeId < disputes.length, "Unknown dispute");
        Dispute storage dispute = disputes[disputeId];
        return (dispute.matter, dispute.parties, dispute.resolved, dispute.competent);
    }

    function getJurisdiction(uint256 jurisdictionId) external view returns (Jurisdiction memory) {
        require(jurisdictionId < jurisdictions.length, "Unknown jurisdiction");
        return jurisdictions[jurisdictionId];
    }

    function getDefaultJurisdiction() external pure returns (string memory) {
        return DEFAULT_JURISDICTION;
    }

    function jurisdictionCount() external view returns (uint256) {
        return jurisdictions.length;
    }

    function disputeCount() external view returns (uint256) {
        return disputes.length;
    }

    /// @notice The number of a jurisdiction
    function idOf(string memory name) public view returns (uint256) {
        uint256 place = places[keccak256(bytes(name))];
        require(place != 0, "Unknown jurisdiction");
        return place - 1;
    }

    function _add(
        string memory name,
        CelestialBody body,
        string memory bodyName,
        string memory legalFramework,
        string[] memory laws
    ) private returns (uint256 id) {
        id = jurisdictions.length;
        require(id < MAX_JURISDICTIONS, "Too many jurisdictions");
        require(bytes(name).length > 0, "Name required");
        require((body == CelestialBody.Other) == (bytes(bodyName).length > 0), "Invalid body");
        bytes32 key = keccak256(bytes(name));
        require(places[key] == 0, "Already added");
        places[key] = id + 1;
        Jurisdiction storage entry = jurisdictions.push();
        entry.name = name;
        entry.body = body;
        entry.bodyName = bodyName;
        entry.legalFramework = legalFramework;
        for (uint256 i = 0; i < laws.length; i++) {
            entry.laws.push(laws[i]);
        }
        entry.active = true;
        emit JurisdictionAdded(id, name);
    }

    function _requireAuthority(uint256 jurisdictionId) private view {
        require(jurisdictionId < jurisdictions.length, "Unknown jurisdiction");
        Jurisdiction storage entry = jurisdictions[jurisdictionId];
        require(entry.active, "Jurisdiction not active");
        require(entry.authority == msg.sender, "Not the authority");
    }

//[later
    function _open(uint256 disputeId) private view returns (Dispute storage dispute) {
        require(disputeId < disputes.length, "Unknown dispute");
        dispute = disputes[disputeId];
        require(!dispute.resolved, "Already resolved");
    }

//later]
    function _isParty(Dispute storage dispute, uint256 jurisdictionId) private view returns (bool) {
        for (uint256 i = 0; i < dispute.parties.length; i++) {
            if (dispute.parties[i] == jurisdictionId) return true;
        }
        return false;
    }

    function _resolve(uint256 disputeId, uint256 jurisdictionId) private {
        disputes[disputeId].resolved = true;
        disputes[disputeId].competent = jurisdictionId;
        emit DisputeResolved(disputeId, jurisdictionId, jurisdictions[jurisdictionId].name);
    }
}
