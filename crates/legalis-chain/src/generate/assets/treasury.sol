import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";

/// @title __NAME__
/// @notice Holds ether and tokens. Spenders pay small sums of ether within a daily limit;
/// everything else needs approvals
/// @dev The admin (the deployer) appoints spenders and approvers, and so could appoint itself:
/// let several persons hold that role together.
contract __NAME__ is AccessControl, ReentrancyGuard {
    using SafeERC20 for IERC20;

    bytes32 public constant SPENDER_ROLE = keccak256("SPENDER_ROLE");
    bytes32 public constant APPROVER_ROLE = keccak256("APPROVER_ROLE");

    /// @notice Most ether that is paid in a day (UTC) without approvals, in wei
    uint256 public constant dailyLimit = __LIMIT__;
    /// @notice A payment of this much or more needs approvals, in wei
    uint256 public constant multiApprovalThreshold = __THRESHOLD__;
    uint256 public constant REQUIRED_APPROVALS = 2;
    /// @notice Time in which a proposal can be carried out
    uint256 public constant PROPOSAL_LIFETIME = 30 days;

    uint256 public spentToday;
    uint256 public lastDay;

    struct Proposal {
        address proposer;
        /// The token to pay, 0 for ether
        address token;
        address to;
        uint256 amount;
        /// Data of the call, for ether only
        bytes data;
        uint256 createdAt;
        address[] approvers;
        bool closed;
    }

    Proposal[] private _proposals;

    event Deposit(address indexed sender, uint256 amount);
    event Withdrawal(address indexed token, address indexed to, uint256 amount);
    event ProposalCreated(
        uint256 indexed proposalId,
        address indexed token,
        address indexed to,
        uint256 amount
    );
    event ProposalApproved(uint256 indexed proposalId, address indexed approver);
    event ProposalExecuted(uint256 indexed proposalId);
    event ProposalCancelled(uint256 indexed proposalId);

    /// @param approvers Who can approve, at least REQUIRED_APPROVALS accounts
    constructor(address[] memory approvers) {
        require(approvers.length >= REQUIRED_APPROVALS, "Not enough approvers");
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        for (uint256 i = 0; i < approvers.length; i++) {
            require(approvers[i] != address(0), "Invalid approver");
            require(_grantRole(APPROVER_ROLE, approvers[i]), "Approver named twice");
        }
__SPENDERS__    }

    receive() external payable {
        emit Deposit(msg.sender, msg.value);
    }

    /// @notice Pays ether below the threshold, within the limit of the day
    function withdraw(address payable to, uint256 amount) external onlyRole(SPENDER_ROLE) nonReentrant {
        require(to != address(0), "Invalid recipient");
        require(amount < multiApprovalThreshold, "Needs approvals");
        uint256 today = block.timestamp / 1 days;
        if (today != lastDay) {
            lastDay = today;
            spentToday = 0;
        }
        require(amount <= dailyLimit - spentToday, "Daily limit exceeded");
        spentToday += amount;
        (bool success, ) = to.call{value: amount}("");
        require(success, "Transfer failed");
        emit Withdrawal(address(0), to, amount);
    }

    /// @notice Proposes a payment of any size
    /// @param token The token to pay, 0 for ether
    /// @param data Data of the call to `to`; empty for a token
    function proposeWithdrawal(address token, address to, uint256 amount, bytes calldata data)
        external
        onlyRole(SPENDER_ROLE)
        returns (uint256 proposalId)
    {
        require(to != address(0) && to != address(this), "Invalid recipient");
        require(token == address(0) || data.length == 0, "No data with a token");
        proposalId = _proposals.length;
        Proposal storage proposal = _proposals.push();
        proposal.proposer = msg.sender;
        proposal.token = token;
        proposal.to = to;
        proposal.amount = amount;
        proposal.data = data;
        proposal.createdAt = block.timestamp;
        emit ProposalCreated(proposalId, token, to, amount);
    }

    /// @notice Approves a proposal of somebody else
    function approveProposal(uint256 proposalId) external onlyRole(APPROVER_ROLE) {
        Proposal storage proposal = _open(proposalId);
        require(msg.sender != proposal.proposer, "Own proposal");
        for (uint256 i = 0; i < proposal.approvers.length; i++) {
            require(proposal.approvers[i] != msg.sender, "Already approved");
        }
        proposal.approvers.push(msg.sender);
        emit ProposalApproved(proposalId, msg.sender);
    }

    /// @notice Pays what was approved. It does not count for the daily limit
    function executeProposal(uint256 proposalId) external onlyRole(SPENDER_ROLE) nonReentrant {
        Proposal storage proposal = _open(proposalId);
        require(approvalsOf(proposalId) >= REQUIRED_APPROVALS, "Insufficient approvals");
        proposal.closed = true;
        emit ProposalExecuted(proposalId);
        emit Withdrawal(proposal.token, proposal.to, proposal.amount);
        if (proposal.token == address(0)) {
            (bool success, ) = proposal.to.call{value: proposal.amount}(proposal.data);
            require(success, "Execution failed");
        } else {
            IERC20(proposal.token).safeTransfer(proposal.to, proposal.amount);
        }
    }

    /// @notice Takes a proposal back: its proposer or an admin
    function cancelProposal(uint256 proposalId) external {
        Proposal storage proposal = _open(proposalId);
        require(
            msg.sender == proposal.proposer || hasRole(DEFAULT_ADMIN_ROLE, msg.sender),
            "Not authorized"
        );
        proposal.closed = true;
        emit ProposalCancelled(proposalId);
    }

    /// @notice Approvals that count: of those who are still approvers
    function approvalsOf(uint256 proposalId) public view returns (uint256 count) {
        require(proposalId < _proposals.length, "Unknown proposal");
        address[] storage approvers = _proposals[proposalId].approvers;
        for (uint256 i = 0; i < approvers.length; i++) {
            if (hasRole(APPROVER_ROLE, approvers[i])) count++;
        }
    }

    function proposals(uint256 proposalId) external view returns (Proposal memory) {
        require(proposalId < _proposals.length, "Unknown proposal");
        return _proposals[proposalId];
    }

    function proposalCount() external view returns (uint256) {
        return _proposals.length;
    }

    function _open(uint256 proposalId) private view returns (Proposal storage proposal) {
        require(proposalId < _proposals.length, "Unknown proposal");
        proposal = _proposals[proposalId];
        require(!proposal.closed, "Proposal closed");
        require(block.timestamp <= proposal.createdAt + PROPOSAL_LIFETIME, "Proposal expired");
    }
}
