import "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";
import "@openzeppelin/contracts/utils/cryptography/EIP712.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title __NAME__Plasma
/// @notice The root chain side of a Plasma Cash chain for ether
/// @dev Each deposit is a coin with a number, which moves as a whole. A block of the operator is
/// the root of a Merkle tree with a place for every coin; the place of a coin holds the transfer
/// that spends it in this block, or zero. An owner leaves with the last two transfers of the coin;
/// anybody can show within the challenge period that the coin was spent afterwards, that it was
/// spent twice, or that its history is wrong.
/// Trusts: nobody with the coins of a user who keeps the proofs of his coins and watches exits.
/// The recipient of a coin has to check its whole history, with a proof for every block since
/// the deposit, before he accepts it. The operator can stop to publish blocks or to hand out
/// proofs: leave then.
contract __NAME__Plasma is EIP712, ReentrancyGuard {
    /// @notice A transfer of a coin: it spends the one in `previousBlock`
    struct Transfer {
        uint32 coin;
        uint256 previousBlock;
        address newOwner;
    }

    /// @notice A transfer with the proof that it is in a block
    struct Included {
        Transfer transfer;
        uint256 blockNumber;
        /// @dev Of the owner before; empty for a deposit
        bytes signature;
        /// @dev One hash per level of the tree, from the leaf up; empty for a deposit
        bytes32[] proof;
    }

    struct Coin {
        address depositor;
        uint96 amount;
        uint256 depositBlock;
        /// @dev The exit that is open or was finished
        uint256 exitId;
        bool withdrawn;
    }

    struct Exit {
        uint32 coin;
        address owner;
        address previousOwner;
        uint256 startedAt;
        uint256 previousBlock;
        uint256 exitBlock;
        uint256 openChallenges;
        State state;
    }

    /// @notice A transfer from the time before the exit that has to be answered
    struct HistoryChallenge {
        address challenger;
        address owner;
        uint256 blockNumber;
        bool open;
    }

    enum State { None, Open, Finished, Cancelled }

    bytes32 public constant TRANSFER_TYPEHASH =
        keccak256("Transfer(uint32 coin,uint256 previousBlock,address newOwner)");
    /// @notice Levels of the tree: one place for each number of a coin
    uint256 public constant TREE_DEPTH = 32;
    /// @notice Blocks of the operator have multiples of it as numbers; deposits lie between them
    uint256 public constant BLOCK_INTERVAL = 1000;
    uint256 public constant CHALLENGE_PERIOD = 7 days;
    /// @notice What an exit, and what a challenge of the history, puts at stake
    uint256 public constant BOND = 0.1 ether;

    address public immutable operator;
    /// @notice The roots of the operator's blocks
    mapping(uint256 => bytes32) public blockRoots;
    uint256 public lastOperatorBlock;
    uint256 public lastBlock;
    mapping(uint32 => Coin) public coins;
    uint32 public coinCount;
    mapping(uint256 => Exit) public exits;
    uint256 public exitCount;
    mapping(uint256 => HistoryChallenge[]) public historyChallenges;
    /// @notice What `withdraw` pays out
    mapping(address => uint256) public credits;

    event BlockSubmitted(uint256 indexed blockNumber, bytes32 root);
    event Deposited(uint32 indexed coin, address indexed owner, uint256 amount, uint256 blockNumber);
    event ExitStarted(uint256 indexed exitId, uint32 indexed coin, address indexed owner, uint256 exitBlock);
    event ExitCancelled(uint256 indexed exitId, address indexed challenger);
    event HistoryChallenged(uint256 indexed exitId, uint256 indexed index, uint256 blockNumber, address owner);
    event HistoryAnswered(uint256 indexed exitId, uint256 indexed index);
    event ExitFinalized(uint256 indexed exitId, uint32 indexed coin, address indexed owner, uint256 amount);
    event Withdrawn(address indexed account, uint256 amount);

    constructor() EIP712("__NAME__Plasma", "1") {
        operator = msg.sender;
    }

    /// @notice Submit the root of a new block (operator only)
    function submitBlock(bytes32 root) external {
        require(msg.sender == operator, "Not operator");
        require(root != bytes32(0), "Empty root");
        lastOperatorBlock += BLOCK_INTERVAL;
        lastBlock = lastOperatorBlock;
        blockRoots[lastOperatorBlock] = root;
        emit BlockSubmitted(lastOperatorBlock, root);
    }

    /// @notice Turn the ether that is sent into a coin of the Plasma chain
    function deposit() external payable returns (uint32 coin) {
        require(msg.value > 0 && msg.value <= type(uint96).max, "Invalid amount");
        require(lastBlock + 1 < lastOperatorBlock + BLOCK_INTERVAL, "Too many deposits before the next block");
        lastBlock += 1;
        coin = coinCount++;
        coins[coin] = Coin(msg.sender, uint96(msg.value), lastBlock, 0, false);
        emit Deposited(coin, msg.sender, msg.value, lastBlock);
    }

    /// @notice What the owner of a coin signs to transfer it, and what a block holds
    function transferHash(Transfer calldata transfer) public view returns (bytes32) {
        return _hashTypedDataV4(
            keccak256(abi.encode(TRANSFER_TYPEHASH, transfer.coin, transfer.previousBlock, transfer.newOwner))
        );
    }

    /// @notice Start to leave with a coin
    /// @param previous The transfer before the last one; its fields are not read when the coin
    /// was never transferred
    /// @param last The transfer that made the caller its owner, or the deposit
    function startExit(Included calldata previous, Included calldata last)
        external
        payable
        returns (uint256 exitId)
    {
        require(msg.value == BOND, "Bond required");
        uint32 number = last.transfer.coin;
        Coin storage coin = coins[number];
        require(!coin.withdrawn, "Coin is gone");
        require(coin.exitId == 0 || exits[coin.exitId].state == State.Cancelled, "Exit already started");
        require(last.transfer.newOwner == msg.sender, "Not the owner of the coin");
        _checkProof(last);
        address previousOwner = address(0);
        uint256 previousBlock = 0;
        if (last.blockNumber != coin.depositBlock) {
            require(previous.transfer.coin == number, "Another coin");
            _checkProof(previous);
            previousOwner = previous.transfer.newOwner;
            previousBlock = previous.blockNumber;
            _checkSpends(last, previousBlock, previousOwner);
        }
        exitId = ++exitCount;
        coin.exitId = exitId;
        exits[exitId] = Exit(
            number, msg.sender, previousOwner, block.timestamp, previousBlock, last.blockNumber, 0, State.Open
        );
        emit ExitStarted(exitId, number, msg.sender, last.blockNumber);
    }

    /// @notice Cancel an exit whose owner spent the coin afterwards
    function challengeSpent(uint256 exitId, Included calldata spend) external {
        Exit storage exit = _open(exitId);
        require(spend.transfer.coin == exit.coin, "Another coin");
        _checkProof(spend);
        _checkSpends(spend, exit.exitBlock, exit.owner);
        _cancel(exitId, exit);
    }

    /// @notice Cancel an exit from the second of two transfers that spend the same one
    function challengeDoubleSpend(uint256 exitId, Included calldata spend) external {
        Exit storage exit = _open(exitId);
        require(exit.previousBlock != 0, "Exit of a deposit");
        require(spend.transfer.coin == exit.coin, "Another coin");
        require(spend.blockNumber < exit.exitBlock, "Not before the exit");
        _checkProof(spend);
        _checkSpends(spend, exit.previousBlock, exit.previousOwner);
        _cancel(exitId, exit);
    }

    /// @notice Name an earlier owner of the coin, who did not spend it as far as the caller knows
    /// @dev Whoever knows the transfer that spends it answers and gets the bond. Without an
    /// answer the exit fails. Only in the first half of the period, so that time is left.
    function challengeHistory(uint256 exitId, Included calldata earlier) external payable returns (uint256 index) {
        require(msg.value == BOND, "Bond required");
        Exit storage exit = _open(exitId);
        require(block.timestamp < exit.startedAt + CHALLENGE_PERIOD / 2, "Too late");
        require(earlier.transfer.coin == exit.coin, "Another coin");
        require(
            earlier.blockNumber >= coins[exit.coin].depositBlock && earlier.blockNumber < exit.previousBlock,
            "Not a part of the history"
        );
        _checkProof(earlier);
        index = historyChallenges[exitId].length;
        historyChallenges[exitId].push(
            HistoryChallenge(msg.sender, earlier.transfer.newOwner, earlier.blockNumber, true)
        );
        exit.openChallenges += 1;
        emit HistoryChallenged(exitId, index, earlier.blockNumber, earlier.transfer.newOwner);
    }

    /// @notice Show the transfer with which the named owner spent the coin
    function answerHistory(uint256 exitId, uint256 index, Included calldata spend) external {
        Exit storage exit = _open(exitId);
        HistoryChallenge storage challenge = historyChallenges[exitId][index];
        require(challenge.open, "Challenge not open");
        require(spend.transfer.coin == exit.coin, "Another coin");
        require(spend.blockNumber <= exit.previousBlock, "Not a part of the history");
        _checkProof(spend);
        _checkSpends(spend, challenge.blockNumber, challenge.owner);
        challenge.open = false;
        exit.openChallenges -= 1;
        credits[msg.sender] += BOND;
        emit HistoryAnswered(exitId, index);
    }

    /// @notice Finish an exit after the challenge period
    /// @dev It succeeds when no challenge of the history is open; its owner is credited with the
    /// coin and the bond. Otherwise it is cancelled, and the challengers take the bond.
    function finalizeExit(uint256 exitId) external {
        Exit storage exit = exits[exitId];
        require(exit.state == State.Open, "Exit not open");
        require(block.timestamp >= exit.startedAt + CHALLENGE_PERIOD, "Challenge period not over");
        if (exit.openChallenges > 0) {
            exit.state = State.Cancelled;
            emit ExitCancelled(exitId, address(0));
            return;
        }
        exit.state = State.Finished;
        Coin storage coin = coins[exit.coin];
        coin.withdrawn = true;
        credits[exit.owner] += uint256(coin.amount) + BOND;
        emit ExitFinalized(exitId, exit.coin, exit.owner, coin.amount);
    }

    /// @notice Get back the bond of a challenge that nobody answered, with a share of the exit's
    /// bond when the challenges ended the exit
    /// @dev The answer has to come before the exit ends; an exit that ended without it leaves
    /// the challenge open for good.
    function reclaimBond(uint256 exitId, uint256 index) external {
        Exit storage exit = exits[exitId];
        require(exit.state == State.Cancelled, "Exit not cancelled");
        HistoryChallenge storage challenge = historyChallenges[exitId][index];
        require(challenge.open, "Challenge not open");
        challenge.open = false;
        uint256 amount = BOND;
        if (exit.owner != address(0)) {
            amount += BOND / exit.openChallenges;
        }
        credits[challenge.challenger] += amount;
    }

    /// @notice Pay out what the caller is credited with
    function withdraw() external nonReentrant {
        uint256 amount = credits[msg.sender];
        require(amount > 0, "Nothing to withdraw");
        credits[msg.sender] = 0;
        emit Withdrawn(msg.sender, amount);
        (bool sent, ) = msg.sender.call{value: amount}("");
        require(sent, "Transfer failed");
    }

    function _open(uint256 exitId) private view returns (Exit storage exit) {
        exit = exits[exitId];
        require(exit.state == State.Open, "Exit not open");
        require(block.timestamp < exit.startedAt + CHALLENGE_PERIOD, "Challenge period over");
    }

    /// @dev The bond goes to the challenger. The owner is cleared: `reclaimBond` then knows that
    /// this bond is given away.
    function _cancel(uint256 exitId, Exit storage exit) private {
        exit.state = State.Cancelled;
        exit.owner = address(0);
        credits[msg.sender] += BOND;
        emit ExitCancelled(exitId, msg.sender);
    }

    /// @dev Requires that `spend` spends the transfer to `owner` in `spentBlock`, signed by him
    function _checkSpends(Included calldata spend, uint256 spentBlock, address owner) private view {
        require(
            spend.transfer.previousBlock == spentBlock && spend.blockNumber > spentBlock,
            "Does not spend that transfer"
        );
        require(
            ECDSA.recoverCalldata(transferHash(spend.transfer), spend.signature) == owner,
            "Not signed by the owner before"
        );
    }

    /// @dev Requires that a transfer is in its block, at the place of its coin
    function _checkProof(Included calldata included) private view {
        uint32 number = included.transfer.coin;
        Coin storage coin = coins[number];
        require(number < coinCount, "No such coin");
        if (included.blockNumber % BLOCK_INTERVAL != 0) {
            // The block of a deposit holds the deposit alone
            require(
                included.blockNumber == coin.depositBlock && included.transfer.previousBlock == 0
                    && included.transfer.newOwner == coin.depositor,
                "Not the deposit of the coin"
            );
            return;
        }
        bytes32 root = blockRoots[included.blockNumber];
        require(root != bytes32(0), "No such block");
        require(included.blockNumber > coin.depositBlock, "Before the deposit");
        require(included.proof.length == TREE_DEPTH, "Invalid proof length");
        bytes32 node = transferHash(included.transfer);
        uint256 place = number;
        for (uint256 i = 0; i < TREE_DEPTH; i++) {
            node = place & 1 == 0
                ? keccak256(abi.encode(node, included.proof[i]))
                : keccak256(abi.encode(included.proof[i], node));
            place >>= 1;
        }
        require(node == root, "Not in the block");
    }
}
