import "@openzeppelin/contracts/governance/Governor.sol";
import "@openzeppelin/contracts/governance/extensions/GovernorSettings.sol";
import "@openzeppelin/contracts/governance/extensions/GovernorCountingSimple.sol";
import "@openzeppelin/contracts/governance/extensions/GovernorVotes.sol";
import "@openzeppelin/contracts/governance/extensions/GovernorVotesQuorumFraction.sol";
import "@openzeppelin/contracts/governance/extensions/GovernorTimelockControl.sol";

/// @title __NAME__
/// @notice Holders of a token decide on amendments of a statute and on calls that the timelock
/// makes
/// @dev For version 5 of the OpenZeppelin contracts. After the deployment the timelock has to
/// give this contract the roles PROPOSER_ROLE and CANCELLER_ROLE, and EXECUTOR_ROLE to this
/// contract or to everyone. The quorum is the part of all votes that has to be cast for a
/// proposal or as an abstention.
contract __NAME__ is
    Governor,
    GovernorSettings,
    GovernorCountingSimple,
    GovernorVotes,
    GovernorVotesQuorumFraction,
    GovernorTimelockControl
{
    string public statuteId = "__STATUTE__";
    /// @notice Votes for a proposal, in percent of those for and against it, that it needs
    uint256 public constant APPROVAL_THRESHOLD = __THRESHOLD__;
    /// @notice Blocks between two proposals of one account
    uint256 public constant PROPOSAL_COOLDOWN = __COOLDOWN__;
    /// @notice Shortest delay of the timelock at the deployment, in seconds
    uint256 public constant TIMELOCK_DELAY = __DELAY__;

    struct StatuteAmendment {
        string amendmentText;
        string rationale;
        uint256 effectiveDate;
    }

    /// @notice The block in which an account may make its next proposal
    mapping(address => uint256) public nextProposalBlock;
    mapping(uint256 => StatuteAmendment) public amendments;
    uint256[] public amendmentHistory;
    uint256 private _executing;
__EMERGENCY_STATE__
    event StatuteAmended(uint256 indexed proposalId, string amendmentText, uint256 effectiveDate);
    event ProposalCreatedWithCooldown(
        uint256 indexed proposalId,
        address indexed proposer,
        uint256 cooldownEnd
    );
__EMERGENCY_EVENTS__
    /// @param votingDelayBlocks Blocks from a proposal to the start of the vote
    /// @param votesToPropose Votes that an account needs to make a proposal
    constructor(
        IVotes token,
        TimelockController timelockContract,
        uint48 votingDelayBlocks,
        uint256 votesToPropose
    )
        Governor("__NAME__")
        GovernorSettings(votingDelayBlocks, __VOTING_PERIOD__, votesToPropose)
        GovernorVotes(token)
        GovernorVotesQuorumFraction(__QUORUM__)
        GovernorTimelockControl(timelockContract)
    {
        require(clock() == block.number, "The token must count blocks");
        require(timelockContract.getMinDelay() >= TIMELOCK_DELAY, "The timelock is too short");
    }

    /// @notice Make a proposal. To amend the statute it calls recordAmendment of this contract
    function propose(
        address[] memory targets,
        uint256[] memory values,
        bytes[] memory calldatas,
        string memory description
    ) public override returns (uint256) {
        require(canPropose(msg.sender), "Proposal cooldown active");
        uint256 cooldownEnd = block.number + PROPOSAL_COOLDOWN;
        nextProposalBlock[msg.sender] = cooldownEnd;
        uint256 proposalId = super.propose(targets, values, calldatas, description);
        emit ProposalCreatedWithCooldown(proposalId, msg.sender, cooldownEnd);
        return proposalId;
    }

    /// @notice Record an amendment: only a proposal that passed can do this, once
    function recordAmendment(string calldata amendmentText, string calldata rationale)
        external
        onlyGovernance
    {
        uint256 proposalId = _executing;
        require(amendments[proposalId].effectiveDate == 0, "Already amended");
        amendments[proposalId] = StatuteAmendment(amendmentText, rationale, block.timestamp);
        amendmentHistory.push(proposalId);
        emit StatuteAmended(proposalId, amendmentText, block.timestamp);
    }

    /// @notice Number of amendments
    function getAmendmentCount() external view returns (uint256) {
        return amendmentHistory.length;
    }

    /// @notice Whether the cooldown of an account is over
    function canPropose(address account) public view returns (bool) {
        return block.number >= nextProposalBlock[account];
    }
__EMERGENCY__
    /// @dev A proposal needs APPROVAL_THRESHOLD percent of the votes for and against it
    function _voteSucceeded(uint256 proposalId)
        internal
        view
        override(Governor, GovernorCountingSimple)
        returns (bool)
    {
        (uint256 againstVotes, uint256 forVotes, ) = proposalVotes(proposalId);
        return forVotes > 0 && forVotes * 100 >= (forVotes + againstVotes) * APPROVAL_THRESHOLD;
    }

    function _executeOperations(
        uint256 proposalId,
        address[] memory targets,
        uint256[] memory values,
        bytes[] memory calldatas,
        bytes32 descriptionHash
    ) internal override(Governor, GovernorTimelockControl) {
        uint256 outer = _executing;
        _executing = proposalId;
        super._executeOperations(proposalId, targets, values, calldatas, descriptionHash);
        _executing = outer;
    }

    // Which of the bases answers

    function votingDelay() public view override(Governor, GovernorSettings) returns (uint256) {
        return super.votingDelay();
    }

    function votingPeriod() public view override(Governor, GovernorSettings) returns (uint256) {
        return super.votingPeriod();
    }

    function proposalThreshold()
        public view override(Governor, GovernorSettings) returns (uint256)
    {
        return super.proposalThreshold();
    }

    function quorum(uint256 timepoint)
        public view override(Governor, GovernorVotesQuorumFraction) returns (uint256)
    {
        return super.quorum(timepoint);
    }

    function state(uint256 proposalId)
        public view override(Governor, GovernorTimelockControl) returns (ProposalState)
    {
        return super.state(proposalId);
    }

    function proposalNeedsQueuing(uint256 proposalId)
        public view override(Governor, GovernorTimelockControl) returns (bool)
    {
        return super.proposalNeedsQueuing(proposalId);
    }

    function _queueOperations(
        uint256 proposalId,
        address[] memory targets,
        uint256[] memory values,
        bytes[] memory calldatas,
        bytes32 descriptionHash
    ) internal override(Governor, GovernorTimelockControl) returns (uint48) {
        return super._queueOperations(proposalId, targets, values, calldatas, descriptionHash);
    }

    function _cancel(
        address[] memory targets,
        uint256[] memory values,
        bytes[] memory calldatas,
        bytes32 descriptionHash
    ) internal override(Governor, GovernorTimelockControl) returns (uint256) {
        return super._cancel(targets, values, calldatas, descriptionHash);
    }

    function _executor()
        internal view override(Governor, GovernorTimelockControl) returns (address)
    {
        return super._executor();
    }
}
