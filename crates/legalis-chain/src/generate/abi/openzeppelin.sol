// What the contracts of OpenZeppelin 5.6 add to the interface of a contract
// that inherits from them, made from their ABIs. It is read for the ABI of a
// generated contract and never written into one.
pragma solidity ^0.8.20;

abstract contract ERC20 {
    error ERC20InsufficientAllowance(address spender, uint256 allowance, uint256 needed);
    error ERC20InsufficientBalance(address sender, uint256 balance, uint256 needed);
    error ERC20InvalidApprover(address approver);
    error ERC20InvalidReceiver(address receiver);
    error ERC20InvalidSender(address sender);
    error ERC20InvalidSpender(address spender);
    event Approval(address indexed owner, address indexed spender, uint256 value);
    event Transfer(address indexed from, address indexed to, uint256 value);
    function allowance(address owner, address spender) external view virtual returns (uint256);
    function approve(address spender, uint256 value) external virtual returns (bool);
    function balanceOf(address account) external view virtual returns (uint256);
    function decimals() external view virtual returns (uint8);
    function name() external view virtual returns (string memory);
    function symbol() external view virtual returns (string memory);
    function totalSupply() external view virtual returns (uint256);
    function transfer(address to, uint256 value) external virtual returns (bool);
    function transferFrom(address from, address to, uint256 value) external virtual returns (bool);
}

abstract contract AccessControl {
    error AccessControlBadConfirmation();
    error AccessControlUnauthorizedAccount(address account, bytes32 neededRole);
    event RoleAdminChanged(bytes32 indexed role, bytes32 indexed previousAdminRole, bytes32 indexed newAdminRole);
    event RoleGranted(bytes32 indexed role, address indexed account, address indexed sender);
    event RoleRevoked(bytes32 indexed role, address indexed account, address indexed sender);
    function DEFAULT_ADMIN_ROLE() external view virtual returns (bytes32);
    function getRoleAdmin(bytes32 role) external view virtual returns (bytes32);
    function grantRole(bytes32 role, address account) external virtual;
    function hasRole(bytes32 role, address account) external view virtual returns (bool);
    function renounceRole(bytes32 role, address callerConfirmation) external virtual;
    function revokeRole(bytes32 role, address account) external virtual;
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
}

abstract contract Ownable {
    error OwnableInvalidOwner(address owner);
    error OwnableUnauthorizedAccount(address account);
    event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);
    function owner() external view virtual returns (address);
    function renounceOwnership() external virtual;
    function transferOwnership(address newOwner) external virtual;
}

abstract contract Pausable {
    error EnforcedPause();
    error ExpectedPause();
    event Paused(address account);
    event Unpaused(address account);
    function paused() external view virtual returns (bool);
}

abstract contract ReentrancyGuard {
    error ReentrancyGuardReentrantCall();
}

abstract contract EIP712 {
    error InvalidShortString();
    error StringTooLong(string str);
    event EIP712DomainChanged();
    function eip712Domain() external view virtual returns (bytes1 fields, string memory name, string memory version, uint256 chainId, address verifyingContract, bytes32 salt, uint256[] memory extensions);
}

abstract contract Governor {
    enum ProposalState { Pending, Active, Canceled, Defeated, Succeeded, Queued, Expired, Executed }
    error FailedCall();
    error GovernorAlreadyCastVote(address voter);
    error GovernorAlreadyQueuedProposal(uint256 proposalId);
    error GovernorDisabledDeposit();
    error GovernorInsufficientProposerVotes(address proposer, uint256 votes, uint256 threshold);
    error GovernorInvalidProposalLength(uint256 targets, uint256 calldatas, uint256 values);
    error GovernorInvalidSignature(address voter);
    error GovernorInvalidVoteParams();
    error GovernorInvalidVoteType();
    error GovernorInvalidVotingPeriod(uint256 votingPeriod);
    error GovernorNonexistentProposal(uint256 proposalId);
    error GovernorNotQueuedProposal(uint256 proposalId);
    error GovernorOnlyExecutor(address account);
    error GovernorQueueNotImplemented();
    error GovernorRestrictedProposer(address proposer);
    error GovernorUnableToCancel(uint256 proposalId, address account);
    error GovernorUnexpectedProposalState(uint256 proposalId, ProposalState current, bytes32 expectedStates);
    error InvalidAccountNonce(address account, uint256 currentNonce);
    error InvalidShortString();
    error SafeCastOverflowedUintDowncast(uint8 bits, uint256 value);
    error StringTooLong(string str);
    event EIP712DomainChanged();
    event ProposalCanceled(uint256 proposalId);
    event ProposalCreated(uint256 proposalId, address proposer, address[] targets, uint256[] values, string[] signatures, bytes[] calldatas, uint256 voteStart, uint256 voteEnd, string description);
    event ProposalExecuted(uint256 proposalId);
    event ProposalQueued(uint256 proposalId, uint256 etaSeconds);
    event VoteCast(address indexed voter, uint256 proposalId, uint8 support, uint256 weight, string reason);
    event VoteCastWithParams(address indexed voter, uint256 proposalId, uint8 support, uint256 weight, string reason, bytes params);
    function BALLOT_TYPEHASH() external view virtual returns (bytes32);
    function CLOCK_MODE() external view virtual returns (string memory);
    function COUNTING_MODE() external view virtual returns (string memory);
    function EXTENDED_BALLOT_TYPEHASH() external view virtual returns (bytes32);
    function cancel(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, bytes32 descriptionHash) external virtual returns (uint256);
    function castVote(uint256 proposalId, uint8 support) external virtual returns (uint256);
    function castVoteBySig(uint256 proposalId, uint8 support, address voter, bytes calldata signature) external virtual returns (uint256);
    function castVoteWithReason(uint256 proposalId, uint8 support, string calldata reason) external virtual returns (uint256);
    function castVoteWithReasonAndParams(uint256 proposalId, uint8 support, string calldata reason, bytes calldata params) external virtual returns (uint256);
    function castVoteWithReasonAndParamsBySig(uint256 proposalId, uint8 support, address voter, string calldata reason, bytes calldata params, bytes calldata signature) external virtual returns (uint256);
    function clock() external view virtual returns (uint48);
    function eip712Domain() external view virtual returns (bytes1 fields, string memory name, string memory version, uint256 chainId, address verifyingContract, bytes32 salt, uint256[] memory extensions);
    function execute(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, bytes32 descriptionHash) external payable virtual returns (uint256);
    function getProposalId(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, bytes32 descriptionHash) external view virtual returns (uint256);
    function getVotes(address account, uint256 timepoint) external view virtual returns (uint256);
    function getVotesWithParams(address account, uint256 timepoint, bytes calldata params) external view virtual returns (uint256);
    function hasVoted(uint256 proposalId, address account) external view virtual returns (bool);
    function hashProposal(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, bytes32 descriptionHash) external pure virtual returns (uint256);
    function name() external view virtual returns (string memory);
    function nonces(address owner) external view virtual returns (uint256);
    function onERC1155BatchReceived(address, address, uint256[] calldata, uint256[] calldata, bytes calldata) external virtual returns (bytes4);
    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external virtual returns (bytes4);
    function onERC721Received(address, address, uint256, bytes calldata) external virtual returns (bytes4);
    function proposalDeadline(uint256 proposalId) external view virtual returns (uint256);
    function proposalEta(uint256 proposalId) external view virtual returns (uint256);
    function proposalNeedsQueuing(uint256) external view virtual returns (bool);
    function proposalProposer(uint256 proposalId) external view virtual returns (address);
    function proposalSnapshot(uint256 proposalId) external view virtual returns (uint256);
    function proposalThreshold() external view virtual returns (uint256);
    function propose(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, string calldata description) external virtual returns (uint256);
    function queue(address[] calldata targets, uint256[] calldata values, bytes[] calldata calldatas, bytes32 descriptionHash) external virtual returns (uint256);
    function quorum(uint256 timepoint) external view virtual returns (uint256);
    function relay(address target, uint256 value, bytes calldata data) external payable virtual;
    function state(uint256 proposalId) external view virtual returns (ProposalState);
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
    function version() external view virtual returns (string memory);
    function votingDelay() external view virtual returns (uint256);
    function votingPeriod() external view virtual returns (uint256);
    receive() external payable virtual;
}

abstract contract GovernorSettings is Governor {
    event ProposalThresholdSet(uint256 oldProposalThreshold, uint256 newProposalThreshold);
    event VotingDelaySet(uint256 oldVotingDelay, uint256 newVotingDelay);
    event VotingPeriodSet(uint256 oldVotingPeriod, uint256 newVotingPeriod);
    function setProposalThreshold(uint256 newProposalThreshold) external virtual;
    function setVotingDelay(uint48 newVotingDelay) external virtual;
    function setVotingPeriod(uint32 newVotingPeriod) external virtual;
}

abstract contract GovernorCountingSimple is Governor {
    function COUNTING_MODE() external pure virtual returns (string memory);
    function proposalVotes(uint256 proposalId) external view virtual returns (uint256 againstVotes, uint256 forVotes, uint256 abstainVotes);
}

abstract contract GovernorVotes is Governor {
    function token() external view virtual returns (address);
}

abstract contract GovernorVotesQuorumFraction is GovernorVotes {
    error CheckpointUnorderedInsertion();
    error GovernorInvalidQuorumFraction(uint256 quorumNumerator, uint256 quorumDenominator);
    event QuorumNumeratorUpdated(uint256 oldQuorumNumerator, uint256 newQuorumNumerator);
    function quorumDenominator() external view virtual returns (uint256);
    function quorumNumerator(uint256 timepoint) external view virtual returns (uint256);
    function quorumNumerator() external view virtual returns (uint256);
    function updateQuorumNumerator(uint256 newQuorumNumerator) external virtual;
}

abstract contract GovernorTimelockControl is Governor {
    event TimelockChange(address oldTimelock, address newTimelock);
    function timelock() external view virtual returns (address);
    function updateTimelock(address newTimelock) external virtual;
}

interface IERC20 {
    event Transfer(address indexed from, address indexed to, uint256 value);
    event Approval(address indexed owner, address indexed spender, uint256 value);
    function totalSupply() external view returns (uint256);
    function balanceOf(address account) external view returns (uint256);
    function transfer(address to, uint256 value) external returns (bool);
    function allowance(address owner, address spender) external view returns (uint256);
    function approve(address spender, uint256 value) external returns (bool);
    function transferFrom(address from, address to, uint256 value) external returns (bool);
}

interface IERC20Metadata is IERC20 {
    function name() external view returns (string memory);
    function symbol() external view returns (string memory);
    function decimals() external view returns (uint8);
}

interface IVotes {
    error VotesExpiredSignature(uint256 expiry);
    event DelegateChanged(address indexed delegator, address indexed fromDelegate, address indexed toDelegate);
    event DelegateVotesChanged(address indexed delegate, uint256 previousVotes, uint256 newVotes);
    function delegate(address delegatee) external;
    function delegateBySig(address delegatee, uint256 nonce, uint256 expiry, uint8 v, bytes32 r, bytes32 s) external;
    function delegates(address account) external view returns (address);
    function getPastTotalSupply(uint256 timepoint) external view returns (uint256);
    function getPastVotes(address account, uint256 timepoint) external view returns (uint256);
    function getVotes(address account) external view returns (uint256);
}

abstract contract TimelockController {
    error AccessControlBadConfirmation();
    error AccessControlUnauthorizedAccount(address account, bytes32 neededRole);
    error FailedCall();
    error TimelockInsufficientDelay(uint256 delay, uint256 minDelay);
    error TimelockInvalidOperationLength(uint256 targets, uint256 payloads, uint256 values);
    error TimelockUnauthorizedCaller(address caller);
    error TimelockUnexecutedPredecessor(bytes32 predecessorId);
    error TimelockUnexpectedOperationState(bytes32 operationId, bytes32 expectedStates);
    event CallExecuted(bytes32 indexed id, uint256 indexed index, address target, uint256 value, bytes data);
    event CallSalt(bytes32 indexed id, bytes32 salt);
    event CallScheduled(bytes32 indexed id, uint256 indexed index, address target, uint256 value, bytes data, bytes32 predecessor, uint256 delay);
    event Cancelled(bytes32 indexed id);
    event MinDelayChange(uint256 oldDuration, uint256 newDuration);
    event RoleAdminChanged(bytes32 indexed role, bytes32 indexed previousAdminRole, bytes32 indexed newAdminRole);
    event RoleGranted(bytes32 indexed role, address indexed account, address indexed sender);
    event RoleRevoked(bytes32 indexed role, address indexed account, address indexed sender);
    function CANCELLER_ROLE() external view virtual returns (bytes32);
    function DEFAULT_ADMIN_ROLE() external view virtual returns (bytes32);
    function EXECUTOR_ROLE() external view virtual returns (bytes32);
    function PROPOSER_ROLE() external view virtual returns (bytes32);
    function cancel(bytes32 id) external virtual;
    function execute(address target, uint256 value, bytes calldata payload, bytes32 predecessor, bytes32 salt) external payable virtual;
    function executeBatch(address[] calldata targets, uint256[] calldata values, bytes[] calldata payloads, bytes32 predecessor, bytes32 salt) external payable virtual;
    function getMinDelay() external view virtual returns (uint256);
    function getOperationState(bytes32 id) external view virtual returns (uint8);
    function getRoleAdmin(bytes32 role) external view virtual returns (bytes32);
    function getTimestamp(bytes32 id) external view virtual returns (uint256);
    function grantRole(bytes32 role, address account) external virtual;
    function hasRole(bytes32 role, address account) external view virtual returns (bool);
    function hashOperation(address target, uint256 value, bytes calldata data, bytes32 predecessor, bytes32 salt) external pure virtual returns (bytes32);
    function hashOperationBatch(address[] calldata targets, uint256[] calldata values, bytes[] calldata payloads, bytes32 predecessor, bytes32 salt) external pure virtual returns (bytes32);
    function isOperation(bytes32 id) external view virtual returns (bool);
    function isOperationDone(bytes32 id) external view virtual returns (bool);
    function isOperationPending(bytes32 id) external view virtual returns (bool);
    function isOperationReady(bytes32 id) external view virtual returns (bool);
    function onERC1155BatchReceived(address, address, uint256[] calldata, uint256[] calldata, bytes calldata) external virtual returns (bytes4);
    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external virtual returns (bytes4);
    function onERC721Received(address, address, uint256, bytes calldata) external virtual returns (bytes4);
    function renounceRole(bytes32 role, address callerConfirmation) external virtual;
    function revokeRole(bytes32 role, address account) external virtual;
    function schedule(address target, uint256 value, bytes calldata data, bytes32 predecessor, bytes32 salt, uint256 delay) external virtual;
    function scheduleBatch(address[] calldata targets, uint256[] calldata values, bytes[] calldata payloads, bytes32 predecessor, bytes32 salt, uint256 delay) external virtual;
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
    function updateDelay(uint256 newDelay) external virtual;
    receive() external payable virtual;
}

abstract contract Initializable {
    error InvalidInitialization();
    error NotInitializing();
    event Initialized(uint64 version);
}

abstract contract UUPSUpgradeable {
    error AddressEmptyCode(address target);
    error ERC1967InvalidImplementation(address implementation);
    error ERC1967NonPayable();
    error FailedCall();
    error UUPSUnauthorizedCallContext();
    error UUPSUnsupportedProxiableUUID(bytes32 slot);
    event Upgraded(address indexed implementation);
    function UPGRADE_INTERFACE_VERSION() external view virtual returns (string memory);
    function proxiableUUID() external view virtual returns (bytes32);
    function upgradeToAndCall(address newImplementation, bytes calldata data) external payable virtual;
}

abstract contract Ownable2Step is Ownable {
    event OwnershipTransferStarted(address indexed previousOwner, address indexed newOwner);
    function acceptOwnership() external virtual;
    function pendingOwner() external view virtual returns (address);
}

abstract contract ContextUpgradeable is Initializable {
}

abstract contract OwnableUpgradeable is Initializable {
    error OwnableInvalidOwner(address owner);
    error OwnableUnauthorizedAccount(address account);
    event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);
    function owner() external view virtual returns (address);
    function renounceOwnership() external virtual;
    function transferOwnership(address newOwner) external virtual;
}

abstract contract PausableUpgradeable is Initializable {
    error EnforcedPause();
    error ExpectedPause();
    event Paused(address account);
    event Unpaused(address account);
    function paused() external view virtual returns (bool);
}

abstract contract AccessControlUpgradeable is Initializable {
    error AccessControlBadConfirmation();
    error AccessControlUnauthorizedAccount(address account, bytes32 neededRole);
    event RoleAdminChanged(bytes32 indexed role, bytes32 indexed previousAdminRole, bytes32 indexed newAdminRole);
    event RoleGranted(bytes32 indexed role, address indexed account, address indexed sender);
    event RoleRevoked(bytes32 indexed role, address indexed account, address indexed sender);
    function DEFAULT_ADMIN_ROLE() external view virtual returns (bytes32);
    function getRoleAdmin(bytes32 role) external view virtual returns (bytes32);
    function grantRole(bytes32 role, address account) external virtual;
    function hasRole(bytes32 role, address account) external view virtual returns (bool);
    function renounceRole(bytes32 role, address callerConfirmation) external virtual;
    function revokeRole(bytes32 role, address account) external virtual;
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
}

abstract contract ERC20Upgradeable is Initializable {
    error ERC20InsufficientAllowance(address spender, uint256 allowance, uint256 needed);
    error ERC20InsufficientBalance(address sender, uint256 balance, uint256 needed);
    error ERC20InvalidApprover(address approver);
    error ERC20InvalidReceiver(address receiver);
    error ERC20InvalidSender(address sender);
    error ERC20InvalidSpender(address spender);
    event Approval(address indexed owner, address indexed spender, uint256 value);
    event Transfer(address indexed from, address indexed to, uint256 value);
    function allowance(address owner, address spender) external view virtual returns (uint256);
    function approve(address spender, uint256 value) external virtual returns (bool);
    function balanceOf(address account) external view virtual returns (uint256);
    function decimals() external view virtual returns (uint8);
    function name() external view virtual returns (string memory);
    function symbol() external view virtual returns (string memory);
    function totalSupply() external view virtual returns (uint256);
    function transfer(address to, uint256 value) external virtual returns (bool);
    function transferFrom(address from, address to, uint256 value) external virtual returns (bool);
}

abstract contract ERC20Burnable is ERC20 {
    function burn(uint256 value) external virtual;
    function burnFrom(address account, uint256 value) external virtual;
}

abstract contract ERC20Pausable is ERC20, Pausable {
}

abstract contract ERC721 {
    error ERC721IncorrectOwner(address sender, uint256 tokenId, address owner);
    error ERC721InsufficientApproval(address operator, uint256 tokenId);
    error ERC721InvalidApprover(address approver);
    error ERC721InvalidOperator(address operator);
    error ERC721InvalidOwner(address owner);
    error ERC721InvalidReceiver(address receiver);
    error ERC721InvalidSender(address sender);
    error ERC721NonexistentToken(uint256 tokenId);
    event Approval(address indexed owner, address indexed approved, uint256 indexed tokenId);
    event ApprovalForAll(address indexed owner, address indexed operator, bool approved);
    event Transfer(address indexed from, address indexed to, uint256 indexed tokenId);
    function approve(address to, uint256 tokenId) external virtual;
    function balanceOf(address owner) external view virtual returns (uint256);
    function getApproved(uint256 tokenId) external view virtual returns (address);
    function isApprovedForAll(address owner, address operator) external view virtual returns (bool);
    function name() external view virtual returns (string memory);
    function ownerOf(uint256 tokenId) external view virtual returns (address);
    function safeTransferFrom(address from, address to, uint256 tokenId) external virtual;
    function safeTransferFrom(address from, address to, uint256 tokenId, bytes calldata data) external virtual;
    function setApprovalForAll(address operator, bool approved) external virtual;
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
    function symbol() external view virtual returns (string memory);
    function tokenURI(uint256 tokenId) external view virtual returns (string memory);
    function transferFrom(address from, address to, uint256 tokenId) external virtual;
}

abstract contract ERC721Enumerable is ERC721 {
    error ERC721EnumerableForbiddenBatchMint();
    error ERC721OutOfBoundsIndex(address owner, uint256 index);
    function tokenByIndex(uint256 index) external view virtual returns (uint256);
    function tokenOfOwnerByIndex(address owner, uint256 index) external view virtual returns (uint256);
    function totalSupply() external view virtual returns (uint256);
}

abstract contract ERC721URIStorage is ERC721 {
    event BatchMetadataUpdate(uint256 _fromTokenId, uint256 _toTokenId);
    event MetadataUpdate(uint256 _tokenId);
}

abstract contract ERC721Burnable is ERC721 {
    function burn(uint256 tokenId) external virtual;
}

abstract contract ERC721Pausable is ERC721, Pausable {
}

abstract contract ERC1155 {
    error ERC1155InsufficientBalance(address sender, uint256 balance, uint256 needed, uint256 tokenId);
    error ERC1155InvalidApprover(address approver);
    error ERC1155InvalidArrayLength(uint256 idsLength, uint256 valuesLength);
    error ERC1155InvalidOperator(address operator);
    error ERC1155InvalidReceiver(address receiver);
    error ERC1155InvalidSender(address sender);
    error ERC1155MissingApprovalForAll(address operator, address owner);
    event ApprovalForAll(address indexed account, address indexed operator, bool approved);
    event TransferBatch(address indexed operator, address indexed from, address indexed to, uint256[] ids, uint256[] values);
    event TransferSingle(address indexed operator, address indexed from, address indexed to, uint256 id, uint256 value);
    event URI(string value, uint256 indexed id);
    function balanceOf(address account, uint256 id) external view virtual returns (uint256);
    function balanceOfBatch(address[] calldata accounts, uint256[] calldata ids) external view virtual returns (uint256[] memory);
    function isApprovedForAll(address account, address operator) external view virtual returns (bool);
    function safeBatchTransferFrom(address from, address to, uint256[] calldata ids, uint256[] calldata values, bytes calldata data) external virtual;
    function safeTransferFrom(address from, address to, uint256 id, uint256 value, bytes calldata data) external virtual;
    function setApprovalForAll(address operator, bool approved) external virtual;
    function supportsInterface(bytes4 interfaceId) external view virtual returns (bool);
    function uri(uint256) external view virtual returns (string memory);
}

abstract contract ERC1155Supply is ERC1155 {
    function exists(uint256 id) external view virtual returns (bool);
    function totalSupply() external view virtual returns (uint256);
    function totalSupply(uint256 id) external view virtual returns (uint256);
}

abstract contract ERC1155Burnable is ERC1155 {
    function burn(address account, uint256 id, uint256 value) external virtual;
    function burnBatch(address account, uint256[] calldata ids, uint256[] calldata values) external virtual;
}

abstract contract ERC1155Pausable is ERC1155, Pausable {
}
