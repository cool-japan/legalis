/// @dev The part of ERC-5805 that this contract needs. The token counts for each account the
/// votes that were delegated to it, also by itself, at every past moment.
interface I__NAME__Votes {
    function getPastVotes(address account, uint256 timepoint) external view returns (uint256);
    function getPastTotalSupply(uint256 timepoint) external view returns (uint256);
}

/// @dev ERC-6372: the clock of a token that does not count blocks.
interface I__NAME__Clock {
    function clock() external view returns (uint48);
}

/// @title __NAME__ - Virtual Governance
/// @notice Holders of a token decide on calls that this contract makes: with its ether, its
/// tokens and its rights in other contracts
/// @dev A vote weighs what the voter had when the proposal was made. Tokens bought or borrowed
/// afterwards do not count, and none is locked.
contract __NAME__ {
    /// @notice Proposal information
    struct Proposal {
        address proposer;
        address target;
        uint256 value;
        bytes data;
        string description;
        uint256 snapshot;
        uint256 endTime;
        uint256 forVotes;
        uint256 againstVotes;
        bool executed;
    }

    /// @notice Part of all votes that has to be cast, in percent
    uint256 public constant QUORUM_PERCENTAGE = __QUORUM__;
    /// @notice Shortest time for a vote, so that the others can see the proposal
    uint256 public constant MIN_VOTING_PERIOD = 1 days;
    /// @notice Longest time for a vote
    uint256 public constant MAX_VOTING_PERIOD = 365 days;

    /// @notice The token whose votes count
    I__NAME__Votes public immutable token;

    mapping(uint256 => Proposal) public proposals;
    mapping(uint256 => mapping(address => bool)) public hasVoted;
    uint256 public proposalCount;

    event ProposalCreated(
        uint256 indexed proposalId,
        address indexed proposer,
        address target,
        uint256 value,
        bytes data,
        string description,
        uint256 endTime
    );
    event VoteCast(uint256 indexed proposalId, address indexed voter, bool support, uint256 weight);
    event ProposalExecuted(uint256 indexed proposalId, bytes result);

    /// @param token_ A token with the functions of ERC-5805, as ERC20Votes and ERC721Votes of
    /// OpenZeppelin have them
    constructor(address token_) {
        require(token_.code.length > 0, "The token is no contract");
        token = I__NAME__Votes(token_);
    }

    /// @notice Takes ether that proposals can spend
    receive() external payable {}

    /// @notice Now, as the token counts time: the block unless it has a clock of its own
    function clock() public view returns (uint256) {
        try I__NAME__Clock(address(token)).clock() returns (uint48 timepoint) {
            return timepoint;
        } catch {
            return block.number;
        }
    }

    /// @notice The votes of an account just before now
    function votingPower(address account) public view returns (uint256) {
        return token.getPastVotes(account, clock() - 1);
    }

    /// @notice Create new proposal: one call that this contract makes when it passes
    /// @param target Who is called
    /// @param value Ether to send, in wei
    /// @param data The call; empty to send ether only
    /// @param votingPeriod Seconds until the vote ends
    function createProposal(
        address target,
        uint256 value,
        bytes calldata data,
        string calldata description,
        uint256 votingPeriod
    ) external returns (uint256) {
        require(votingPower(msg.sender) > 0, "No voting power");
        require(votingPeriod >= MIN_VOTING_PERIOD, "Voting period too short");
        require(votingPeriod <= MAX_VOTING_PERIOD, "Voting period too long");
        require(data.length == 0 || target.code.length > 0, "The target is no contract");

        uint256 proposalId = proposalCount++;
        Proposal storage proposal = proposals[proposalId];
        proposal.proposer = msg.sender;
        proposal.target = target;
        proposal.value = value;
        proposal.data = data;
        proposal.description = description;
        proposal.snapshot = clock();
        proposal.endTime = block.timestamp + votingPeriod;

        emit ProposalCreated(proposalId, msg.sender, target, value, data, description, proposal.endTime);
        return proposalId;
    }

    /// @notice Cast vote on proposal, from the block after it was made
    function castVote(uint256 proposalId, bool support) external {
        require(proposalId < proposalCount, "No such proposal");
        Proposal storage proposal = proposals[proposalId];
        require(block.timestamp < proposal.endTime, "Voting ended");
        require(clock() > proposal.snapshot, "Voting not begun");
        require(!hasVoted[proposalId][msg.sender], "Already voted");

        uint256 weight = token.getPastVotes(msg.sender, proposal.snapshot);
        require(weight > 0, "No voting power");

        hasVoted[proposalId][msg.sender] = true;
        if (support) {
            proposal.forVotes += weight;
        } else {
            proposal.againstVotes += weight;
        }
        emit VoteCast(proposalId, msg.sender, support, weight);
    }

    /// @notice Make the call of a proposal that passed. Anyone can do so, once; when the call
    /// fails, nothing has happened and it can be tried again
    function executeProposal(uint256 proposalId) external returns (bytes memory) {
        require(proposalId < proposalCount, "No such proposal");
        Proposal storage proposal = proposals[proposalId];
        require(block.timestamp >= proposal.endTime, "Voting not ended");
        require(!proposal.executed, "Already executed");

        uint256 cast = proposal.forVotes + proposal.againstVotes;
        uint256 all = token.getPastTotalSupply(proposal.snapshot);
        require(cast * 100 >= all * QUORUM_PERCENTAGE, "Quorum not reached");
        require(proposal.forVotes > proposal.againstVotes, "Proposal rejected");

        proposal.executed = true;
        bytes memory data = proposal.data;
        require(data.length == 0 || proposal.target.code.length > 0, "The target is no contract");
        (bool success, bytes memory result) = proposal.target.call{value: proposal.value}(data);
        require(success, "The call failed");
        emit ProposalExecuted(proposalId, result);
        return result;
    }
}
