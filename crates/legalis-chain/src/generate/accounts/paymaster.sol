//[verifying
import {ECDSA} from "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";
import {MessageHashUtils} from "@openzeppelin/contracts/utils/cryptography/MessageHashUtils.sol";
//verifying]
//[token
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
//token]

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

interface IEntryPoint {
    function balanceOf(address account) external view returns (uint256);

    function depositTo(address account) external payable;

    function withdrawTo(address payable withdrawAddress, uint256 withdrawAmount) external;

    function addStake(uint32 unstakeDelaySec) external payable;

    function unlockStake() external;

    function withdrawStake(address payable withdrawAddress) external;
}

/// @title __NAME__
//[verifying
/// @notice An ERC-4337 paymaster that pays the gas of operations its signer has approved
/// @dev After the 52 bytes of address and gas limits, `paymasterAndData` holds
/// abi.encodePacked(uint48 validUntil, uint48 validAfter, signature), where the signature is
/// that of the signer over `approvalHash` as an Ethereum signed message
//verifying]
//[token
/// @notice An ERC-4337 paymaster that pays the gas of accounts for tokens
/// @dev After the 52 bytes of address and gas limits, `paymasterAndData` holds
/// abi.encodePacked(address token, uint256 maxTokens). The account needs to have given this
/// contract an allowance. The most that an operation can cost is taken before it runs, and the
/// rest given back after it. Bundlers ask a paymaster that does this for a stake.
//token]
//[deposit
/// @notice An ERC-4337 paymaster that pays the gas of accounts from what was deposited for them
//deposit]
contract __NAME__ {
//[token
    using SafeERC20 for IERC20;

//token]
    /// @notice The entry point, v0.7 or later
    IEntryPoint public immutable entryPoint;
    address public immutable owner;
//[funded
    /// @notice Wei that the deployment puts into the deposit of this contract, at least
    uint256 public constant INITIAL_DEPOSIT = __DEPOSIT__;
//funded]
//[verifying
    address public verifyingSigner;

    event SignerChanged(address indexed previousSigner, address indexed newSigner);
//verifying]
//[token
    /// @notice Smallest units of a token for one ether of gas; 0 if the token is not taken
    /// @dev The owner has to keep the prices up to date
    mapping(address => uint256) public tokensPerEther;

    event TokenPriceSet(address indexed token, uint256 tokensPerEther);
    event GasPaid(address indexed account, address indexed token, uint256 tokens);
//token]
//[deposit
    /// @notice Wei that an account can still use for gas
    mapping(address => uint256) public deposits;
    /// @notice The sum of `deposits`, with what running operations have reserved
    uint256 public totalDeposits;

    event Deposited(address indexed account, uint256 amount);
    event Withdrawn(address indexed account, uint256 amount);
    event GasPaid(address indexed account, uint256 cost);
//deposit]

//[!verifying
    /// @notice The least `paymasterPostOpGasLimit` that an operation needs
    uint256 public constant POST_OP_GAS = __POST_OP_GAS__;

//!verifying]
    modifier onlyOwner() {
        require(msg.sender == owner, "Only owner");
        _;
    }

    modifier onlyEntryPoint() {
        require(msg.sender == address(entryPoint), "Only the entry point");
        _;
    }

    constructor(address entryPoint___PARAMETERS__)__PAYABLE__ {
        require(entryPoint_.code.length > 0, "Entry point has no code");
        entryPoint = IEntryPoint(entryPoint_);
        owner = msg.sender;
//[verifying
        require(signer_ != address(0), "Signer required");
        verifyingSigner = signer_;
        emit SignerChanged(address(0), signer_);
//verifying]
//[token
        require(tokensPerEther_.length == __COUNT__, "One price for each token");
__PRICES__
//token]
//[funded
        require(msg.value >= INITIAL_DEPOSIT, "Initial deposit required");
        IEntryPoint(entryPoint_).depositTo{value: msg.value}(address(this));
//funded]
    }

    /// @notice Add to what this contract can pay at the entry point
//[deposit
    /// @dev For no account in particular: see `depositFor`
//deposit]
    function deposit() external payable {
        entryPoint.depositTo{value: msg.value}(address(this));
    }

    function getDeposit() external view returns (uint256) {
        return entryPoint.balanceOf(address(this));
    }

//[!deposit
    function withdrawTo(address payable to, uint256 amount) external onlyOwner {
        entryPoint.withdrawTo(to, amount);
    }
//!deposit]
//[deposit
    /// @notice The owner takes what belongs to no account
    function withdrawTo(address payable to, uint256 amount) external onlyOwner {
        require(entryPoint.balanceOf(address(this)) >= totalDeposits + amount, "Deposits of accounts");
        entryPoint.withdrawTo(to, amount);
    }

    /// @notice Pay in for the gas of an account
    function depositFor(address account) external payable {
        require(account != address(0), "Account required");
        deposits[account] += msg.value;
        totalDeposits += msg.value;
        entryPoint.depositTo{value: msg.value}(address(this));
        emit Deposited(account, msg.value);
    }

    /// @notice An account takes back what it has not used
    function withdraw(address payable to, uint256 amount) external {
        require(deposits[msg.sender] >= amount, "Insufficient balance");
        deposits[msg.sender] -= amount;
        totalDeposits -= amount;
        entryPoint.withdrawTo(to, amount);
        emit Withdrawn(msg.sender, amount);
    }
//deposit]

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

//[verifying
    function setSigner(address newSigner) external onlyOwner {
        require(newSigner != address(0), "Signer required");
        emit SignerChanged(verifyingSigner, newSigner);
        verifyingSigner = newSigner;
    }

    /// @notice What the signer signs: the operation without its signatures, for this contract
    /// on this chain. It is good once, since it holds the nonce of the account.
    function approvalHash(PackedUserOperation calldata userOp, uint48 validUntil, uint48 validAfter)
        public
        view
        returns (bytes32)
    {
        return keccak256(abi.encode(
            userOp.sender,
            userOp.nonce,
            keccak256(userOp.initCode),
            keccak256(userOp.callData),
            userOp.accountGasLimits,
            bytes32(userOp.paymasterAndData[20:52]),
            userOp.preVerificationGas,
            userOp.gasFees,
            block.chainid,
            address(this),
            validUntil,
            validAfter
        ));
    }

    /// @notice Called by the entry point: has the signer approved the operation?
    /// @return context Empty: there is nothing to do after the operation
    /// @return validationData The time in which the approval is good, with 1 for no approval
    function validatePaymasterUserOp(PackedUserOperation calldata userOp, bytes32, uint256)
        external
        view
        onlyEntryPoint
        returns (bytes memory context, uint256 validationData)
    {
        require(userOp.paymasterAndData.length == 52 + 12 + 65, "Wrong length of paymasterAndData");
        uint48 validUntil = uint48(bytes6(userOp.paymasterAndData[52:58]));
        uint48 validAfter = uint48(bytes6(userOp.paymasterAndData[58:64]));
        bytes32 digest = MessageHashUtils.toEthSignedMessageHash(approvalHash(userOp, validUntil, validAfter));
        (address signer, ECDSA.RecoverError problem, ) =
            ECDSA.tryRecoverCalldata(digest, userOp.paymasterAndData[64:]);
        bool approved = problem == ECDSA.RecoverError.NoError && signer == verifyingSigner;
        validationData = (uint256(validAfter) << 208) | (uint256(validUntil) << 160) | (approved ? 0 : 1);
        return ("", validationData);
    }
//verifying]
//[token
    /// @notice Set the price of ether in a token; 0 to take the token no more
    function setTokenPrice(address token, uint256 tokensPerEther_) external onlyOwner {
        _setTokenPrice(token, tokensPerEther_);
    }

    /// @notice Take tokens that operations have paid
    /// @dev Of a running operation the tokens are here too, but only within the call of the
    /// entry point
    function withdrawTokens(IERC20 token, address to, uint256 amount) external onlyOwner {
        token.safeTransfer(to, amount);
    }

    function _setTokenPrice(address token, uint256 tokensPerEther_) private {
        require(token.code.length > 0, "Token has no code");
        tokensPerEther[token] = tokensPerEther_;
        emit TokenPriceSet(token, tokensPerEther_);
    }

    /// @dev Rounded up
    function _inTokens(uint256 cost, uint256 price) private pure returns (uint256) {
        return (cost * price + 1 ether - 1) / 1 ether;
    }

    /// @notice Called by the entry point: takes the most that the operation can cost
    function validatePaymasterUserOp(PackedUserOperation calldata userOp, bytes32, uint256 maxCost)
        external
        onlyEntryPoint
        returns (bytes memory context, uint256 validationData)
    {
        require(userOp.paymasterAndData.length == 52 + 20 + 32, "Wrong length of paymasterAndData");
        IERC20 token = IERC20(address(bytes20(userOp.paymasterAndData[52:72])));
        uint256 price = tokensPerEther[address(token)];
        require(price != 0, "Token not allowed");
        uint256 taken = _inTokens(maxCost, price);
        require(taken <= uint256(bytes32(userOp.paymasterAndData[72:104])), "More tokens than allowed");
        uint256 before = token.balanceOf(address(this));
        token.safeTransferFrom(userOp.sender, address(this), taken);
        require(token.balanceOf(address(this)) >= before + taken, "Tokens missing");
        return (abi.encode(userOp.sender, token, price, taken, _extraGas(userOp)), 0);
    }

    /// @notice Called by the entry point: gives back what was not needed
    function postOp(uint8, bytes calldata context, uint256 actualGasCost, uint256 actualUserOpFeePerGas)
        external
        onlyEntryPoint
    {
        (address account, IERC20 token, uint256 price, uint256 taken, uint256 extraGas) =
            abi.decode(context, (address, IERC20, uint256, uint256, uint256));
        uint256 due = _inTokens(actualGasCost + extraGas * actualUserOpFeePerGas, price);
        if (due < taken) {
            token.safeTransfer(account, taken - due);
        } else {
            due = taken;
        }
        emit GasPaid(account, address(token), due);
    }
//token]
//[deposit
    /// @notice Called by the entry point: reserves the most an operation can cost
    function validatePaymasterUserOp(PackedUserOperation calldata userOp, bytes32, uint256 maxCost)
        external
        onlyEntryPoint
        returns (bytes memory context, uint256 validationData)
    {
        require(deposits[userOp.sender] >= maxCost, "Insufficient deposit");
        deposits[userOp.sender] -= maxCost;
        return (abi.encode(userOp.sender, maxCost, _extraGas(userOp)), 0);
    }

    /// @notice Called by the entry point: gives back what was not needed
    function postOp(uint8, bytes calldata context, uint256 actualGasCost, uint256 actualUserOpFeePerGas)
        external
        onlyEntryPoint
    {
        (address account, uint256 reserved, uint256 extraGas) = abi.decode(context, (address, uint256, uint256));
        uint256 cost = actualGasCost + extraGas * actualUserOpFeePerGas;
        if (cost > reserved) {
            cost = reserved;
        }
        deposits[account] += reserved - cost;
        totalDeposits -= cost;
        emit GasPaid(account, cost);
    }
//deposit]
//[!verifying

    /// @dev Gas that the entry point charges without having told `postOp`: that of `postOp`
    /// itself and the tenth of the unused gas of the call. This is the most it can be, so that
    /// an account pays a little too much rather than this contract.
    function _extraGas(PackedUserOperation calldata userOp) private pure returns (uint256) {
        uint256 postOpGas = uint128(bytes16(userOp.paymasterAndData[36:52]));
        require(postOpGas >= POST_OP_GAS, "Too little gas for postOp");
        uint256 callGas = uint128(uint256(userOp.accountGasLimits));
        return postOpGas + callGas / 10;
    }
//!verifying]
}
