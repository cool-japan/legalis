import {ECDSA} from "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";
import {MessageHashUtils} from "@openzeppelin/contracts/utils/cryptography/MessageHashUtils.sol";

/// @dev A user operation as the entry points of ERC-4337 take it from v0.7 on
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

/// @title __NAME__
/// @notice An ERC-4337 account that acts for its owner
/// @dev A key signs the hash of a user operation as an Ethereum signed message
/// (`personal_sign`), with every version of the entry point. The nonces are those
/// of the entry point.
contract __NAME__ {
    /// @notice The entry point, v0.7 or later
    address public immutable entryPoint;
    address public owner;
//[sessions
    /// @notice Counts the owners: the session keys of one end with the next
    uint256 public era;
//sessions]
//[sessions

    /// @notice A function that a session key may call; 0x00000000 for a payment without a call
    struct Permission {
        address target;
        bytes4 selector;
    }

    struct SessionKey {
        uint48 validAfter;
        uint48 validUntil;
        uint256 limit;
        uint256 spent;
        uint256 grant;
    }

    /// @dev By era and key
    mapping(uint256 => mapping(address => SessionKey)) private sessionKeys;
    /// @dev By grant, target and function, so that a new grant starts without permissions
    mapping(uint256 => mapping(address => mapping(bytes4 => bool))) private permitted;
    uint256 private grants;
//[paymaster
    /// @notice The paymasters that session keys may use
    mapping(address => bool) public trustedPaymasters;
//paymaster]
//sessions]
//[recovery

    /// @notice Time in which the owner can stop a recovery
    uint256 public constant RECOVERY_DELAY = 2 days;
    mapping(address => bool) public isGuardian;
    uint256 public guardianCount;
    /// @notice Goes up whenever recoveries start over
    uint256 public recoveryRound;
    /// @notice Who a guardian supports, by round
    mapping(uint256 => mapping(address => address)) public supported;
    /// @notice Number of guardians behind a new owner, by round
    mapping(uint256 => mapping(address => uint256)) public supporters;
    /// @notice When a majority was behind a new owner, by round
    mapping(uint256 => mapping(address => uint256)) public agreedAt;
//recovery]
//[limits

    /// @notice The most wei that calls can take from the account in a day. The fees of
    /// user operations and tokens do not count.
    uint256 public dailySpendingLimit;
    uint256 public spentToday;
    uint256 public lastSpendDay;
    /// @notice A higher limit, and when it can be put in force
    uint256 public pendingLimit;
    uint256 public pendingLimitAt;

    event LimitProposed(uint256 limit, uint256 from);
    event LimitSet(uint256 limit);
//limits]

    event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);
//[sessions
    event SessionKeyAdded(address indexed key, uint48 validAfter, uint48 validUntil, uint256 limit);
    event SessionKeyRevoked(address indexed key);
//[paymaster
    event PaymasterTrusted(address indexed paymaster, bool trusted);
//paymaster]
//sessions]
//[recovery
    event GuardianSet(address indexed guardian, bool present);
    event RecoverySupported(address indexed guardian, address indexed newOwner);
    event RecoveryAgreed(address indexed newOwner, uint256 executableFrom);
    event RecoveryCancelled();
//recovery]

    /// @dev The owner signs for a call of the account to itself, or calls from its own address
    modifier onlyOwner() {
        require(msg.sender == owner || msg.sender == address(this), "Only owner");
        _;
    }

    modifier onlyEntryPointOrOwner() {
        require(msg.sender == entryPoint || msg.sender == owner, "Not EntryPoint or Owner");
        _;
    }

    constructor(address entryPoint_, address owner___LIMIT_PARAMETER__) payable {
        require(entryPoint_.code.length > 0, "Entry point has no code");
        require(owner_ != address(0), "Owner required");
        entryPoint = entryPoint_;
        owner = owner_;
        emit OwnershipTransferred(address(0), owner_);
//[limits
        dailySpendingLimit = dailySpendingLimit_;
        emit LimitSet(dailySpendingLimit_);
//limits]
__GUARDIANS__    }

    receive() external payable {}

    /// @notice Called by the entry point: is the operation signed by a key that may do it?
    /// @return validationData 0 or the time in which the signature is good, 1 for no
    function validateUserOp(PackedUserOperation calldata userOp, bytes32 userOpHash, uint256 missingAccountFunds)
        external
        returns (uint256 validationData)
    {
        require(msg.sender == entryPoint, "Only the entry point");
        validationData = _validate(userOp, userOpHash);
        if (missingAccountFunds > 0) {
            (bool paid, ) = payable(msg.sender).call{value: missingAccountFunds}("");
            require(paid, "Prefund failed");
        }
    }

    function execute(address target, uint256 value, bytes calldata data) external onlyEntryPointOrOwner {
        _call(target, value, data);
    }

    /// @notice Make several calls, all of them or none
    function executeBatch(address[] calldata targets, uint256[] calldata values, bytes[] calldata datas)
        external
        onlyEntryPointOrOwner
    {
        require(targets.length == values.length && targets.length == datas.length, "Wrong array lengths");
        for (uint256 i = 0; i < targets.length; i++) {
            _call(targets[i], values[i], datas[i]);
        }
    }

    function transferOwnership(address newOwner) external onlyOwner {
        _setOwner(newOwner);
    }

//[sessions
    /// @notice Let a key sign operations that call `execute` with one of `permissions`
    /// @param limit The most wei it can spend, fees included as far as the account pays them.
    /// The fees count with the most that they can come to.
    function addSessionKey(
        address key,
        uint48 validAfter,
        uint48 validUntil,
        uint256 limit,
        Permission[] calldata permissions
    ) external onlyOwner {
        require(key != address(0) && key != owner, "Invalid key");
        require(validUntil > validAfter && validUntil > block.timestamp, "Invalid time");
        require(permissions.length > 0, "No permissions");
        uint256 grant = ++grants;
        for (uint256 i = 0; i < permissions.length; i++) {
            require(permissions[i].target != address(this), "Not the account itself");
            permitted[grant][permissions[i].target][permissions[i].selector] = true;
        }
        sessionKeys[era][key] = SessionKey(validAfter, validUntil, limit, 0, grant);
        emit SessionKeyAdded(key, validAfter, validUntil, limit);
    }

    function revokeSessionKey(address key) external onlyOwner {
        delete sessionKeys[era][key];
        emit SessionKeyRevoked(key);
    }

    function sessionKey(address key) external view returns (SessionKey memory) {
        return sessionKeys[era][key];
    }

    /// @notice May the key call this function? Its time and its limit are not looked at.
    function mayCall(address key, address target, bytes4 selector) external view returns (bool) {
        return permitted[sessionKeys[era][key].grant][target][selector];
    }

//[paymaster
    /// @notice Let session keys use a paymaster, or stop it
    /// @dev A paymaster may take tokens of the account that it has an allowance for,
    /// which no limit of a session key counts
    function setTrustedPaymaster(address paymaster, bool trusted) external onlyOwner {
        trustedPaymasters[paymaster] = trusted;
        emit PaymasterTrusted(paymaster, trusted);
    }

//paymaster]
//sessions]
//[recovery
    function addGuardian(address guardian) external onlyOwner {
        require(guardian != address(0) && guardian != owner && guardian != address(this), "Invalid guardian");
        _addGuardian(guardian);
        recoveryRound++;
    }

    function removeGuardian(address guardian) external onlyOwner {
        require(isGuardian[guardian], "Not guardian");
        isGuardian[guardian] = false;
        guardianCount--;
        recoveryRound++;
        emit GuardianSet(guardian, false);
    }

    /// @notice How many guardians have to agree: more than half
    function guardianThreshold() public view returns (uint256) {
        return guardianCount / 2 + 1;
    }

    /// @notice A guardian names a new owner; only its last word counts
    function supportRecovery(address newOwner) external {
        require(isGuardian[msg.sender], "Not guardian");
        require(newOwner != address(0) && newOwner != address(this) && newOwner != owner, "Invalid owner");
        address before = supported[recoveryRound][msg.sender];
        require(before != newOwner, "Already supported");
        if (before != address(0)) {
            supporters[recoveryRound][before]--;
            if (supporters[recoveryRound][before] < guardianThreshold()) {
                agreedAt[recoveryRound][before] = 0;
            }
        }
        supported[recoveryRound][msg.sender] = newOwner;
        supporters[recoveryRound][newOwner]++;
        emit RecoverySupported(msg.sender, newOwner);
        if (supporters[recoveryRound][newOwner] >= guardianThreshold() && agreedAt[recoveryRound][newOwner] == 0) {
            agreedAt[recoveryRound][newOwner] = block.timestamp;
            emit RecoveryAgreed(newOwner, block.timestamp + RECOVERY_DELAY);
        }
    }

    /// @notice Anyone can carry out what the guardians agreed on, after the delay
    function executeRecovery(address newOwner) external {
        uint256 agreed = agreedAt[recoveryRound][newOwner];
        require(agreed != 0, "Not enough approvals");
        require(block.timestamp >= agreed + RECOVERY_DELAY, "Recovery delay not over");
        _setOwner(newOwner);
    }

    /// @notice The owner stops a recovery
    /// @dev Guardians are for a lost key: against one who has the key they cannot win,
    /// since that one can cancel too
    function cancelRecovery() external onlyOwner {
        recoveryRound++;
        emit RecoveryCancelled();
    }

//recovery]
//[limits
    /// @notice A lower limit is in force at once, a higher one a day after it is proposed,
    /// with `applyDailyLimit`
    function setDailyLimit(uint256 newLimit) external onlyOwner {
        if (newLimit <= dailySpendingLimit) {
            dailySpendingLimit = newLimit;
            pendingLimitAt = 0;
            emit LimitSet(newLimit);
        } else {
            pendingLimit = newLimit;
            pendingLimitAt = block.timestamp + 1 days;
            emit LimitProposed(newLimit, pendingLimitAt);
        }
    }

    function applyDailyLimit() external onlyOwner {
        require(pendingLimitAt != 0 && block.timestamp >= pendingLimitAt, "No limit is due");
        pendingLimitAt = 0;
        dailySpendingLimit = pendingLimit;
        emit LimitSet(pendingLimit);
    }

    function _spend(uint256 amount) private {
        uint256 today = block.timestamp / 1 days;
        if (today != lastSpendDay) {
            spentToday = 0;
            lastSpendDay = today;
        }
        require(amount <= dailySpendingLimit && spentToday <= dailySpendingLimit - amount, "Exceeds daily limit");
        spentToday += amount;
    }

//limits]
    /// @dev Reads no clock: the entry point checks the time that this returns
    function _validate(PackedUserOperation calldata userOp, bytes32 userOpHash) private__VIEW__ returns (uint256) {
//[!paymaster
        if (userOp.paymasterAndData.length != 0) {
            return 1;
        }
//!paymaster]
        (address signer, ECDSA.RecoverError problem, ) =
            ECDSA.tryRecoverCalldata(MessageHashUtils.toEthSignedMessageHash(userOpHash), userOp.signature);
        if (problem != ECDSA.RecoverError.NoError) {
            return 1;
        }
//[sessions
        if (signer == owner) {
            return 0;
        }
        return _validateSession(sessionKeys[era][signer], userOp);
//sessions]
//[!sessions
        return signer == owner ? 0 : 1;
//!sessions]
    }

//[sessions
    function _validateSession(SessionKey storage session, PackedUserOperation calldata userOp)
        private
        returns (uint256)
    {
        if (session.grant == 0 || userOp.callData.length < 4 || bytes4(userOp.callData[:4]) != this.execute.selector) {
            return 1;
        }
        (address target, uint256 cost, bytes memory data) = abi.decode(userOp.callData[4:], (address, uint256, bytes));
        if (data.length != 0 && data.length < 4) {
            return 1;
        }
        bytes4 selector = bytes4(data);
        if ((data.length != 0 && selector == bytes4(0)) || !permitted[session.grant][target][selector]) {
            return 1;
        }
//[paymaster
        if (userOp.paymasterAndData.length != 0) {
            if (!trustedPaymasters[address(bytes20(userOp.paymasterAndData))]) {
                return 1;
            }
        } else {
            cost += _mostFees(userOp);
        }
//paymaster]
//[!paymaster
        cost += _mostFees(userOp);
//!paymaster]
        if (cost > session.limit - session.spent) {
            return 1;
        }
        session.spent += cost;
        return (uint256(session.validAfter) << 208) | (uint256(session.validUntil) << 160);
    }

    /// @dev What the entry point asks the account for in advance
    function _mostFees(PackedUserOperation calldata userOp) private pure returns (uint256) {
        uint256 verificationGas = uint256(userOp.accountGasLimits) >> 128;
        uint256 callGas = uint128(uint256(userOp.accountGasLimits));
        uint256 maxFeePerGas = uint128(uint256(userOp.gasFees));
        return (verificationGas + callGas + userOp.preVerificationGas) * maxFeePerGas;
    }

//sessions]
//[recovery
    function _addGuardian(address guardian) private {
        require(!isGuardian[guardian], "Already guardian");
        isGuardian[guardian] = true;
        guardianCount++;
        emit GuardianSet(guardian, true);
    }

//recovery]
    function _setOwner(address newOwner) private {
        require(newOwner != address(0) && newOwner != address(this), "Invalid owner");
        emit OwnershipTransferred(owner, newOwner);
        owner = newOwner;
//[sessions
        era++;
//sessions]
//[recovery
        recoveryRound++;
//recovery]
    }

    function _call(address target, uint256 value, bytes calldata data) private {
        require(data.length == 0 || target.code.length > 0, "Target has no code");
//[limits
        if (target != address(this)) {
            _spend(value);
        }
//limits]
        (bool success, bytes memory result) = target.call{value: value}(data);
        if (!success) {
            require(result.length > 0, "Call failed");
            assembly { revert(add(result, 32), mload(result)) }
        }
    }
}
