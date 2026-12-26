import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
//[signed
import {EIP712} from "@openzeppelin/contracts/utils/cryptography/EIP712.sol";
import {SignatureChecker} from "@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol";
//signed]

/// @title __NAME__
/// @notice Users state what they give and what they want for it; whoever delivers that is paid
/// @dev What a user gives is held here until then. Tokens that charge a fee are refused
//[signed
contract __NAME__ is ReentrancyGuard, EIP712 {
//signed]
//[!signed
contract __NAME__ is ReentrancyGuard {
//!signed]
    using SafeERC20 for IERC20;

    struct Intent {
        address user;
        address sellToken;
        uint256 sellAmount;
        address buyToken;
        /// @dev The least that the user gets for all of `sellAmount`
        uint256 buyAmount;
        uint256 deadline;
        uint256 nonce;
    }

    struct Status {
        Intent intent;
        /// @dev What of `sellAmount` is still held here
        uint256 remaining;
        bool open;
    }

    /// @notice Most seconds between the creation of an intent and its deadline
    uint256 public constant MAX_VALIDITY = __VALIDITY__;
    bytes32 public constant INTENT_TYPEHASH = keccak256(
        "Intent(address user,address sellToken,uint256 sellAmount,address buyToken,uint256 buyAmount,uint256 deadline,uint256 nonce)"
    );

    mapping(bytes32 => Status) private intents;
    /// @notice Nonces that a user has used or given up
    mapping(address => mapping(uint256 => bool)) public nonceUsed;
//[solvers
    address public immutable owner;
    mapping(address => bool) public authorizedSolvers;

    event SolverAuthorized(address indexed solver, bool authorized);
//solvers]

    event IntentCreated(bytes32 indexed intentHash, address indexed user, uint256 deadline);
    event IntentExecuted(bytes32 indexed intentHash, address indexed solver, uint256 sold, uint256 bought);
    event IntentCancelled(bytes32 indexed intentHash, uint256 returned);

    constructor() __CONSTRUCTOR__{
//[solvers
        owner = msg.sender;
//solvers]
    }

//[solvers
    /// @notice Let a solver execute intents, or stop it
    function authorizeSolver(address solver, bool authorized) external {
        require(msg.sender == owner, "Only owner");
        authorizedSolvers[solver] = authorized;
        emit SolverAuthorized(solver, authorized);
    }

//solvers]
    /// @notice State an intent of your own and hand over what you give
    /// @dev This contract needs an allowance for `sellAmount`
    function createIntent(Intent calldata intent) external nonReentrant returns (bytes32) {
        require(intent.user == msg.sender, "Not your intent");
        return _create(intent);
    }

//[signed
    /// @notice State an intent that its user has signed (EIP-712)
    /// @dev Anybody may bring it; what the user gives comes from the user
    function createSignedIntent(Intent calldata intent, bytes calldata signature)
        external
        nonReentrant
        returns (bytes32)
    {
        bytes32 digest = _hashTypedDataV4(hashOf(intent));
        require(SignatureChecker.isValidSignatureNow(intent.user, digest, signature), "Invalid signature");
        return _create(intent);
    }

    /// @notice What a user signs for an intent
    function digestOf(Intent calldata intent) external view returns (bytes32) {
        return _hashTypedDataV4(hashOf(intent));
    }

//signed]
    /// @notice Deliver what the user wants, and get what the user gives
    /// @dev This contract needs an allowance of the solver for `buyAmount`
    function executeIntent(bytes32 intentHash) external {
        _execute(intentHash, intents[intentHash].remaining);
    }

//[partial
    /// @notice Execute part of an intent, at no worse a price for the user
    /// @param sellAmount How much of what the user gives the solver takes
    function executePartially(bytes32 intentHash, uint256 sellAmount) external {
        _execute(intentHash, sellAmount);
    }

//partial]
    /// @notice Take back what is left of an intent
    /// @dev After the deadline anybody may send it back to the user
    function cancelIntent(bytes32 intentHash) external nonReentrant {
        Status storage status = intents[intentHash];
        require(status.open, "Not open");
        require(
            msg.sender == status.intent.user || block.timestamp > status.intent.deadline,
            "Not your intent"
        );
        uint256 returned = status.remaining;
        status.open = false;
        status.remaining = 0;
        IERC20(status.intent.sellToken).safeTransfer(status.intent.user, returned);
        emit IntentCancelled(intentHash, returned);
    }

    /// @notice Give up a nonce, so that nothing signed with it can be used
    function useNonce(uint256 nonce) external {
        nonceUsed[msg.sender][nonce] = true;
    }

    /// @notice An intent, what is still held for it, and whether it can be executed
    function getIntent(bytes32 intentHash)
        external
        view
        returns (Intent memory intent, uint256 remaining, bool open)
    {
        Status storage status = intents[intentHash];
        return (status.intent, status.remaining, status.open && block.timestamp <= status.intent.deadline);
    }

    /// @notice The name of an intent here
    function hashOf(Intent calldata intent) public pure returns (bytes32) {
        return keccak256(abi.encode(INTENT_TYPEHASH, intent));
    }

    function _create(Intent calldata intent) private returns (bytes32 intentHash) {
        require(intent.deadline > block.timestamp, "Invalid deadline");
        require(intent.deadline - block.timestamp <= MAX_VALIDITY, "Deadline too late");
        require(intent.sellAmount > 0 && intent.buyAmount > 0, "Invalid amount");
        require(intent.sellToken != intent.buyToken, "Same token");
        require(intent.buyToken.code.length > 0, "Not a token");
        require(!nonceUsed[intent.user][intent.nonce], "Nonce already used");
        nonceUsed[intent.user][intent.nonce] = true;
        intentHash = hashOf(intent);
        intents[intentHash] = Status(intent, intent.sellAmount, true);
        emit IntentCreated(intentHash, intent.user, intent.deadline);
        _collect(IERC20(intent.sellToken), intent.user, address(this), intent.sellAmount);
    }

    function _execute(bytes32 intentHash, uint256 sold) private nonReentrant {
//[solvers
        require(authorizedSolvers[msg.sender], "Unauthorized solver");
//solvers]
        Status storage status = intents[intentHash];
        Intent memory intent = status.intent;
        require(status.open, "Not open");
        require(block.timestamp <= intent.deadline, "Intent expired");
        require(sold > 0 && sold <= status.remaining, "Invalid amount");
        // Rounded up: a part never costs the user more than the whole.
        uint256 bought = Math.mulDiv(intent.buyAmount, sold, intent.sellAmount, Math.Rounding.Ceil);
        status.remaining -= sold;
        if (status.remaining == 0) {
            status.open = false;
        }
        _collect(IERC20(intent.buyToken), msg.sender, intent.user, bought);
        IERC20(intent.sellToken).safeTransfer(msg.sender, sold);
        emit IntentExecuted(intentHash, msg.sender, sold, bought);
    }

    /// @dev The full amount has to arrive
    function _collect(IERC20 token, address from, address to, uint256 amount) private {
        uint256 balance = token.balanceOf(to);
        token.safeTransferFrom(from, to, amount);
        require(token.balanceOf(to) == balance + amount, "Amount not received in full");
    }
}
