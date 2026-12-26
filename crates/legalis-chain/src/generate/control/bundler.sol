//[v6
struct UserOperation {
    address sender;
    uint256 nonce;
    bytes initCode;
    bytes callData;
    uint256 callGasLimit;
    uint256 verificationGasLimit;
    uint256 preVerificationGas;
    uint256 maxFeePerGas;
    uint256 maxPriorityFeePerGas;
    bytes paymasterAndData;
    bytes signature;
}
//v6]
//[!v6
struct PackedUserOperation {
    address sender;
    uint256 nonce;
    bytes initCode;
    bytes callData;
    bytes32 accountGasLimits;
    uint256 preVerificationGas;
    bytes32 gasFees;
    bytes paymasterAndData;
    bytes signature;
}
//!v6]

interface IEntryPoint {
    function handleOps(__OPERATION__[] calldata ops, address payable beneficiary) external;

    function getNonce(address sender, uint192 key) external view returns (uint256 nonce);
//[sponsor

    function balanceOf(address account) external view returns (uint256);

    function depositTo(address account) external payable;

    function withdrawTo(address payable withdrawAddress, uint256 withdrawAmount) external;

    function addStake(uint32 unstakeDelaySec) external payable;

    function unlockStake() external;

    function withdrawStake(address payable withdrawAddress) external;
//sponsor]
}

/// @title BundlerEntryPoint
//[relay
/// @notice Hands user operations of authorized bundlers to the ERC-4337 entry point __VERSION__
//relay]
//[sponsor
/// @notice Pays the gas of accounts that have a budget here (an ERC-4337 paymaster)
//sponsor]
/// @dev It does not replace the entry point, which checks and executes the operations
contract BundlerEntryPoint {
    /// @notice EntryPoint __VERSION__
    IEntryPoint public constant entryPoint = IEntryPoint(__ENTRY_POINT__);
    address public immutable owner;
//[relay
    mapping(address => bool) public authorizedBundlers;

    event OperationsHandled(address indexed bundler, uint256 count);
    event BundlerAuthorized(address indexed bundler, bool authorized);
//relay]
//[sponsor
    /// @notice Gas for `postOp` itself, which the entry point charges but does not report
    uint256 public constant POST_OP_GAS = 45_000;
    /// @notice What is left to spend for an account, in wei
    mapping(address => uint256) public budgets;

    event BudgetSet(address indexed account, uint256 budget);
    event GasSponsored(address indexed account, uint256 cost);
//sponsor]

    modifier onlyOwner() {
        require(msg.sender == owner, "Only owner");
        _;
    }

    constructor() {
        owner = msg.sender;
//[relay
        authorizedBundlers[msg.sender] = true;
        emit BundlerAuthorized(msg.sender, true);
//relay]
    }

    /// @notice Next nonce of an account, for the key 0
    function getNonce(address account) external view returns (uint256) {
        return entryPoint.getNonce(account, 0);
    }

//[relay
    /// @notice Authorize a bundler, or stop it
    function setBundlerAuthorization(address bundler, bool authorized) external onlyOwner {
        authorizedBundlers[bundler] = authorized;
        emit BundlerAuthorized(bundler, authorized);
    }

//[batch
    /// @notice Have the entry point execute a bundle
    /// @param beneficiary Who gets the gas fees that the accounts pay
    function handleOps(__OPERATION__[] calldata ops, address payable beneficiary) external {
        require(authorizedBundlers[msg.sender], "Unauthorized bundler");
        require(ops.length > 0, "No operations");
        entryPoint.handleOps(ops, beneficiary);
        emit OperationsHandled(msg.sender, ops.length);
    }

//batch]
//[!batch
    /// @notice Have the entry point execute one operation
    /// @param beneficiary Who gets the gas fee that the account pays
    function handleOp(__OPERATION__ calldata op, address payable beneficiary) external {
        require(authorizedBundlers[msg.sender], "Unauthorized bundler");
        __OPERATION__[] memory ops = new __OPERATION__[](1);
        ops[0] = op;
        entryPoint.handleOps(ops, beneficiary);
        emit OperationsHandled(msg.sender, 1);
    }

//!batch]
//relay]
//[sponsor
    modifier onlyEntryPoint() {
        require(msg.sender == address(entryPoint), "Only the entry point");
        _;
    }

    /// @notice Set how much gas is paid for an account, in wei
    function setBudget(address account, uint256 budget) external onlyOwner {
        budgets[account] = budget;
        emit BudgetSet(account, budget);
    }

    /// @notice Add to the deposit that the gas is paid from
    function deposit() external payable {
        entryPoint.depositTo{value: msg.value}(address(this));
    }

    function getDeposit() external view returns (uint256) {
        return entryPoint.balanceOf(address(this));
    }

    function withdrawTo(address payable to, uint256 amount) external onlyOwner {
        entryPoint.withdrawTo(to, amount);
    }

    /// @notice Stake at the entry point, which bundlers may ask a paymaster for
    function addStake(uint32 unstakeDelaySec) external payable onlyOwner {
        entryPoint.addStake{value: msg.value}(unstakeDelaySec);
    }

    function unlockStake() external onlyOwner {
        entryPoint.unlockStake();
    }

    function withdrawStake(address payable to) external onlyOwner {
        entryPoint.withdrawStake(to);
    }

    /// @notice Called by the entry point: reserves the most an operation can cost
    function validatePaymasterUserOp(__OPERATION__ calldata userOp, bytes32, uint256 maxCost)
        external
        onlyEntryPoint
        returns (bytes memory context, uint256 validationData)
    {
        uint256 budget = budgets[userOp.sender];
        require(budget >= maxCost, "Budget exceeded");
        budgets[userOp.sender] = budget - maxCost;
        return (abi.encode(userOp.sender, maxCost), 0);
    }

//[v6
    /// @notice Called by the entry point: gives back what was not needed
    function postOp(uint8, bytes calldata context, uint256 actualGasCost) external onlyEntryPoint {
        uint256 cost = actualGasCost + POST_OP_GAS * tx.gasprice;
//v6]
//[!v6
    /// @notice Called by the entry point: gives back what was not needed
    /// @dev The operation needs a paymasterPostOpGasLimit of POST_OP_GAS
    function postOp(uint8, bytes calldata context, uint256 actualGasCost, uint256 actualUserOpFeePerGas)
        external
        onlyEntryPoint
    {
        uint256 cost = actualGasCost + POST_OP_GAS * actualUserOpFeePerGas;
//!v6]
        (address account, uint256 reserved) = abi.decode(context, (address, uint256));
        if (cost > reserved) {
            cost = reserved;
        }
        budgets[account] += reserved - cost;
        emit GasSponsored(account, cost);
    }
//sponsor]
}
