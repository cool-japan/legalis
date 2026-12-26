import "@openzeppelin/contracts/access/Ownable2Step.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title __NAME__
/// @notice Holds ether that operators pay out, until the circuit breaks
/// @dev Trusts: the operators with what the limits leave to them, and the owner with all of it.
contract __NAME__ is Ownable2Step, ReentrancyGuard {
    /// @notice Seconds that the circuit stays broken at least
    uint256 public constant COOLDOWN_PERIOD = __COOLDOWN__;
//[volume
    /// @notice Most wei that leave in one block
    uint256 public constant MAX_VOLUME = __VOLUME__;
//volume]
//[count
    /// @notice Most payments in one block
    uint256 public constant MAX_TX_PER_BLOCK = __COUNT__;
//count]

    /// @notice Who may pay out and break the circuit, besides the owner
    mapping(address => bool) public isOperator;
    /// @notice When the circuit was broken; 0 if it was not, or was reset
    uint256 public brokenAt;
//[volume
    uint256 public volumeThisBlock;
//volume]
//[count
    uint256 public txCountThisBlock;
//count]
//[limits
    uint256 public lastBlockNumber;
//limits]

    event Deposited(address indexed sender, uint256 amount);
    event Executed(address indexed operator, address indexed to, uint256 amount);
    event CircuitBroken(string reason, uint256 timestamp);
    event CircuitReset(uint256 timestamp);
    event OperatorSet(address indexed operator, bool allowed);

    modifier onlyOperator() {
        require(isOperator[msg.sender] || msg.sender == owner(), "Not an operator");
        _;
    }

    constructor() Ownable(msg.sender) {}

    receive() external payable {
        emit Deposited(msg.sender, msg.value);
    }

    /// @notice Whether payments are stopped
    function circuitBroken() public view returns (bool) {
//[timed
        return brokenAt != 0 && block.timestamp < brokenAt + COOLDOWN_PERIOD;
//timed]
//[!timed
        return brokenAt != 0;
//!timed]
    }

    function setOperator(address operator, bool allowed) external onlyOwner {
        isOperator[operator] = allowed;
        emit OperatorSet(operator, allowed);
    }

    /// @notice Stop all payments
    function breakCircuit(string calldata reason) external onlyOperator {
        _break(reason);
    }

    /// @notice Allow payments again, after the cooldown
    function resetCircuit() external onlyOwner {
        require(brokenAt != 0, "Circuit not broken");
        require(block.timestamp >= brokenAt + COOLDOWN_PERIOD, "Cooldown period not elapsed");
        brokenAt = 0;
        emit CircuitReset(block.timestamp);
    }

    /// @notice Pay `amount` wei to `to`
//[auto
    /// @return paid False when the payment would exceed a limit: the circuit is broken then, and
    /// nothing is paid. The call does not fail, because that would undo the breaking.
//auto]
//[!auto
    /// @return paid Always true: a payment that is refused fails
//!auto]
    function execute(address to, uint256 amount) external onlyOperator nonReentrant returns (bool paid) {
        require(!circuitBroken(), "Circuit breaker activated");
        require(to != address(0), "Invalid recipient");
        require(amount <= address(this).balance, "Insufficient balance");
//[limits
        if (block.number != lastBlockNumber) {
            lastBlockNumber = block.number;
//[volume
            volumeThisBlock = 0;
//volume]
//[count
            txCountThisBlock = 0;
//count]
        }
//limits]
//[count
        if (txCountThisBlock >= MAX_TX_PER_BLOCK) {
//[auto
            _break("Too many transactions in block");
            return false;
//auto]
//[!auto
            revert("Too many transactions in block");
//!auto]
        }
        txCountThisBlock += 1;
//count]
//[volume
        if (amount > MAX_VOLUME - volumeThisBlock) {
//[auto
            _break("Volume threshold exceeded");
            return false;
//auto]
//[!auto
            revert("Volume threshold exceeded");
//!auto]
        }
        volumeThisBlock += amount;
//volume]
        emit Executed(msg.sender, to, amount);
        (bool success, ) = to.call{value: amount}("");
        require(success, "Transfer failed");
        return true;
    }

    function _break(string memory reason) private {
        brokenAt = block.timestamp;
        emit CircuitBroken(reason, block.timestamp);
    }
}
