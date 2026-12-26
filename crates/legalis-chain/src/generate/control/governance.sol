/// @title StatuteGovernance
/// @notice Proposals about statutes, decided by weighted votes
/// @dev A proposal is a call that this contract makes when it has passed: make this contract
/// the owner of a registry or statute contract to let the voters decide about it
contract StatuteGovernance {
    enum ProposalState { Pending, Active, Succeeded, Defeated, Executed }

    struct Proposal {
        bytes32 statuteId;
        address proposer;
        string description;
        address target;
        bytes data;
        uint256 votesFor;
        uint256 votesAgainst;
        /// @dev The voting power at the end of this block counts
        uint256 snapshot;
        uint256 startTime;
        uint256 endTime;
        bool executed;
        mapping(address => bool) hasVoted;
    }

    struct Checkpoint {
        uint256 blockNumber;
        uint256 power;
    }

    address public admin;
    uint256 public proposalCount;
    uint256 public constant votingPeriod = 7 days;
    /// @notice Share of all voting power that has to vote, in percent
    uint256 public constant quorum = 40;
    mapping(uint256 => Proposal) public proposals;

    mapping(address => Checkpoint[]) private powerOf;
    Checkpoint[] private total;

    event AdminChanged(address indexed previousAdmin, address indexed newAdmin);
    event VotingPowerGranted(address indexed voter, uint256 power);
    event ProposalCreated(uint256 indexed proposalId, bytes32 indexed statuteId, address proposer);
    event VoteCast(uint256 indexed proposalId, address indexed voter, bool support, uint256 weight);
    event ProposalExecuted(uint256 indexed proposalId);

    modifier onlyAdmin() {
        require(msg.sender == admin, "Only admin");
        _;
    }

    constructor() {
        admin = msg.sender;
        emit AdminChanged(address(0), msg.sender);
    }

    /// @notice Hand over who grants voting power
    /// @dev To this contract itself, if the voters shall decide about that too
    function changeAdmin(address newAdmin) external onlyAdmin {
        require(newAdmin != address(0), "Invalid admin");
        emit AdminChanged(admin, newAdmin);
        admin = newAdmin;
    }

    /// @notice Propose that this contract calls `target` with `data`
    /// @param statuteId ID of the statute that it is about
    /// @param description What the call does, for the voters
    function propose(bytes32 statuteId, string memory description, address target, bytes memory data)
        external
        returns (uint256 proposalId)
    {
        require(target.code.length > 0, "Target has no code");
        uint256 snapshot = block.number - 1;
        require(_at(powerOf[msg.sender], snapshot) > 0, "No voting power");
        proposalId = proposalCount++;
        Proposal storage proposal = proposals[proposalId];
        proposal.statuteId = statuteId;
        proposal.proposer = msg.sender;
        proposal.description = description;
        proposal.target = target;
        proposal.data = data;
        proposal.snapshot = snapshot;
        proposal.startTime = block.timestamp;
        proposal.endTime = block.timestamp + votingPeriod;
        emit ProposalCreated(proposalId, statuteId, msg.sender);
    }

    /// @notice Cast a vote on a proposal
    /// @param support True for yes, false for no
    function castVote(uint256 proposalId, bool support) external {
        require(state(proposalId) == ProposalState.Active, "Proposal not active");
        Proposal storage proposal = proposals[proposalId];
        require(!proposal.hasVoted[msg.sender], "Already voted");
        uint256 weight = _at(powerOf[msg.sender], proposal.snapshot);
        require(weight > 0, "No voting power");
        proposal.hasVoted[msg.sender] = true;
        if (support) {
            proposal.votesFor += weight;
        } else {
            proposal.votesAgainst += weight;
        }
        emit VoteCast(proposalId, msg.sender, support, weight);
    }

    /// @notice Make the call of a proposal that has passed
    /// @dev Anybody may; a call that reverts can be tried again
    function execute(uint256 proposalId) external returns (bytes memory result) {
        require(state(proposalId) == ProposalState.Succeeded, "Proposal has not passed");
        Proposal storage proposal = proposals[proposalId];
        proposal.executed = true;
        bool success;
        (success, result) = proposal.target.call(proposal.data);
        if (!success) {
            require(result.length > 0, "Execution failed");
            assembly { revert(add(result, 32), mload(result)) }
        }
        emit ProposalExecuted(proposalId);
    }

    /// @notice Where a proposal stands
    function state(uint256 proposalId) public view returns (ProposalState) {
        require(proposalId < proposalCount, "Unknown proposal");
        Proposal storage proposal = proposals[proposalId];
        if (proposal.executed) {
            return ProposalState.Executed;
        }
        if (block.timestamp <= proposal.endTime) {
            return ProposalState.Active;
        }
        uint256 votes = proposal.votesFor + proposal.votesAgainst;
        bool enough = votes * 100 >= _at(total, proposal.snapshot) * quorum;
        return enough && proposal.votesFor > proposal.votesAgainst
            ? ProposalState.Succeeded
            : ProposalState.Defeated;
    }

    /// @notice Set the voting power of an address
    /// @dev It counts for proposals that are made in a later block
    function grantVotingPower(address voter, uint256 power) external onlyAdmin {
        require(power <= type(uint128).max, "Too much power");
        _write(total, votingPowerTotal() - votingPower(voter) + power);
        _write(powerOf[voter], power);
        emit VotingPowerGranted(voter, power);
    }

    /// @notice The voting power of an address now
    function votingPower(address voter) public view returns (uint256) {
        return _at(powerOf[voter], block.number);
    }

    /// @notice All voting power now
    function votingPowerTotal() public view returns (uint256) {
        return _at(total, block.number);
    }

    function _write(Checkpoint[] storage all, uint256 power) private {
        if (all.length > 0 && all[all.length - 1].blockNumber == block.number) {
            all[all.length - 1].power = power;
        } else {
            all.push(Checkpoint(block.number, power));
        }
    }

    function _at(Checkpoint[] storage all, uint256 blockNumber) private view returns (uint256) {
        uint256 low = 0;
        uint256 high = all.length;
        while (low < high) {
            uint256 middle = (low + high) / 2;
            if (all[middle].blockNumber <= blockNumber) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        return low == 0 ? 0 : all[low - 1].power;
    }
}
