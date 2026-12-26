//[twap
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

/// @dev An average price, as ContractGenerator::generate_twap_oracle writes it
interface IAveragePrice {
    function decimals() external view returns (uint8);

    function getTwap() external view returns (uint256);
}

//twap]
__SOLVER____BASE__/// @title __NAME__
/// @notice __OUTCOME__
/// @dev An intent: a solver brings the outcome about, and is paid when it is there.
/// __STRATEGY__
__NOTES__contract __NAME__ __INHERITS__{
//[twap
    using SafeERC20 for IERC20Metadata;

//twap]
    enum IntentStatus { Pending, Completed, Cancelled }

    struct Intent {
        string id;
        string outcome;
        uint256 deadline;
        IntentStatus status;
        address solver;
        uint256 solverFee;
    }

    Intent public intent;
    address public immutable owner;
    /// @notice The name of the intent for solvers
    bytes32 public immutable intentId;
    /// @notice Most that a solver is paid, in basis points of the ether it is given
    uint256 public constant MAX_FEE_BPS = __FEE_BPS__;
//[gas
    /// @notice Most gas for the solver
    uint256 public constant MAX_GAS = __MAX_GAS__;
//gas]
//[output
    /// @notice Least wei that the solver has to send here
    uint256 public constant MIN_OUTPUT = __MIN_OUTPUT__;
//output]
    bool private entered;

    event IntentCreated(string id, string outcome, uint256 deadline);
    event IntentCompleted(string id, address indexed solver, uint256 fee, uint256 timestamp);
    event IntentCancelled(string id);
//[missed
    event ConstraintMissed(string constraint, uint256 value);
//missed]

    modifier onlyOwner() {
        require(msg.sender == owner, "Not authorized");
        _;
    }

    modifier nonReentrant() {
        require(!entered, "Reentrant call");
        entered = true;
        _;
        entered = false;
    }

    /// @notice State the intent. The ether for it comes along or later
    constructor(__PARAMETERS__) payable __INITIALIZER__{
        owner = msg.sender;
        intentId = keccak256(abi.encode(block.chainid, address(this), "__ID__"));
        intent = Intent({
            id: "__ID__",
            outcome: "__OUTCOME_TEXT__",
            deadline: __DEADLINE__,
            status: IntentStatus.Pending,
            solver: address(0),
            solverFee: 0
        });
//[relay
        require(relay != address(0), "Relay required");
        privateRelay = relay;
//relay]
//[threshold
        require(keyHolders.length <= 64, "Too many key holders");
        require(keyThreshold > 0 && keyThreshold <= keyHolders.length, "Invalid threshold");
        for (uint256 i = 0; i < keyHolders.length; i++) {
            require(keyHolders[i] != address(0) && !isKeyHolder[keyHolders[i]], "Invalid key holder");
            isKeyHolder[keyHolders[i]] = true;
        }
        KEY_THRESHOLD = keyThreshold;
//threshold]
//[twap
        require(address(outputToken).code.length > 0, "Not a token");
        require(address(averagePrice).code.length > 0, "Not a price");
        token = outputToken;
        average = averagePrice;
        // Units of the token per wei, times the units of the price
        scale = 10 ** (18 + uint256(averagePrice.decimals()));
        unit = 10 ** uint256(outputToken.decimals());
//twap]
        emit IntentCreated(intent.id, intent.outcome, intent.deadline);
    }

    receive() external payable {}

    /// @notice Whether all preconditions hold now
    function checkPreconditions() public view returns (bool) {
__PRECONDITIONS__        return true;
    }

    /// @notice Whether all postconditions hold now
    function checkPostconditions() public view returns (bool) {
__POSTCONDITIONS__        return true;
    }

//[plain
    /// @notice Have a solver bring about the outcome
    /// @param solver A contract with the interface IIntentSolver
    /// @param value Wei that the solver is given for it
    /// @param fee Wei that the solver is paid afterwards
    /// @param instructions What the solver is told
    function executeIntent(address solver, uint256 value, uint256 fee, bytes calldata instructions)
        external
        onlyOwner
        nonReentrant
    {
//[twap
        uint256 least = leastOutput(value);
        uint256 balance = token.balanceOf(address(this));
//twap]
        _execute(solver, value, fee, instructions);
//[twap
        require(token.balanceOf(address(this)) >= balance + least, "Worse than the average price");
//twap]
    }

//plain]
//[twap
    IERC20Metadata public immutable token;
    IAveragePrice public immutable average;
    uint256 private immutable scale;
    uint256 private immutable unit;
    /// @notice How far below the average price a solver may stay, in basis points
    uint256 public constant MAX_SLIPPAGE_BPS = __SLIPPAGE__;

    /// @notice Least units of the token for `value` wei
    function leastOutput(uint256 value) public view returns (uint256) {
        uint256 price = average.getTwap();
        require(price > 0, "No price");
        uint256 fair = Math.mulDiv(value * unit, price, scale, Math.Rounding.Ceil);
        uint256 least = Math.mulDiv(fair, 10_000 - MAX_SLIPPAGE_BPS, 10_000, Math.Rounding.Ceil);
        require(least > 0, "Nothing to convert");
        return least;
    }

    /// @notice Take the tokens that were delivered
    function withdrawToken() external onlyOwner nonReentrant {
        token.safeTransfer(owner, token.balanceOf(address(this)));
    }

//twap]
//[commit
    /// @notice Blocks after the commitment in which it can be revealed
    uint256 public constant REVEAL_WINDOW = 200;
    bytes32 public commitment;
    uint256 public committedAt;

    event IntentCommitted(bytes32 commitment);

    /// @notice Commit to an execution without telling which; replaces an earlier commitment
    /// @param newCommitment What `commitmentOf` gives, calculated off-chain
    function commitIntent(bytes32 newCommitment) external onlyOwner {
        require(intent.status == IntentStatus.Pending, "Intent not pending");
        require(newCommitment != bytes32(0), "Empty commitment");
        commitment = newCommitment;
        committedAt = block.number;
        emit IntentCommitted(newCommitment);
    }

    /// @notice Reveal the committed execution, and have it done
    function revealIntent(
        address solver,
        uint256 value,
        uint256 fee,
        bytes calldata instructions,
        bytes32 salt
    ) external onlyOwner nonReentrant {
        require(commitment != bytes32(0), "No commitment");
        require(block.number > committedAt, "Too early");
        require(block.number <= committedAt + REVEAL_WINDOW, "Too late");
        require(
            commitmentOf(msg.sender, solver, value, fee, instructions, salt) == commitment,
            "Not what was committed"
        );
        commitment = bytes32(0);
        _execute(solver, value, fee, instructions);
    }

//commit]
//[relay
    /// @notice Who hands in the orders; the owner gives them to nobody else
    address public privateRelay;

    event RelaySet(address indexed relay);

__DECLARATION__
    modifier onlyPrivateRelay() {
        require(msg.sender == privateRelay, "Use the private relay");
        _;
    }

    /// @notice Name another relay
    function setRelay(address relay) external onlyOwner {
        require(relay != address(0), "Relay required");
        privateRelay = relay;
        emit RelaySet(relay);
    }

    /// @notice Execute what the owner signed and gave to the relay
    function executeOrder(
        address solver,
        uint256 value,
        uint256 fee,
        bytes calldata instructions,
        uint256 deadline,
        bytes calldata signature
    ) external onlyPrivateRelay nonReentrant {
__REQUIRE__        _execute(solver, value, fee, instructions);
    }

//relay]
//[threshold
    /// @notice Key holders that have to release their share before the execution
    uint256 public immutable KEY_THRESHOLD;
    mapping(address => bool) public isKeyHolder;
    /// @notice Number of the current ciphertext
    uint256 public round;
    bytes public ciphertext;
    /// @notice What `commitmentOf` gives for the plaintext
    bytes32 public commitment;
    uint256 public encryptedAt;
    uint256 public releasedShares;
    mapping(uint256 => mapping(address => bool)) public hasReleased;

    event IntentEncrypted(uint256 indexed round, bytes ciphertext, bytes32 commitment);
    event ShareReleased(uint256 indexed round, address indexed keyHolder, bytes share);

    /// @notice Submit an execution that nobody can read yet; replaces an earlier one
    /// @param encrypted The execution, encrypted off-chain for the key holders
    /// @param newCommitment What `commitmentOf` gives for it, calculated off-chain
    function submitEncryptedIntent(bytes calldata encrypted, bytes32 newCommitment) external onlyOwner {
        require(intent.status == IntentStatus.Pending, "Intent not pending");
        require(encrypted.length > 0 && encrypted.length <= 8192, "Invalid ciphertext");
        require(newCommitment != bytes32(0), "Empty commitment");
        round++;
        ciphertext = encrypted;
        commitment = newCommitment;
        encryptedAt = block.number;
        releasedShares = 0;
        emit IntentEncrypted(round, encrypted, newCommitment);
    }

    /// @notice Publish a share of the decryption, now that the ciphertext is in the chain
    /// @dev The share is used off-chain. A wrong one shows when it does not decrypt
    function releaseShare(uint256 ofRound, bytes calldata share) external {
        require(isKeyHolder[msg.sender], "Not a key holder");
        require(ofRound == round && commitment != bytes32(0), "Not the current round");
        require(block.number > encryptedAt, "Too early");
        require(!hasReleased[ofRound][msg.sender], "Already released");
        hasReleased[ofRound][msg.sender] = true;
        releasedShares++;
        emit ShareReleased(ofRound, msg.sender, share);
    }

    /// @notice Execute what was decrypted. Anybody may: only the plaintext fits the commitment
    function executeDecrypted(
        address solver,
        uint256 value,
        uint256 fee,
        bytes calldata instructions,
        bytes32 salt
    ) external nonReentrant {
        require(commitment != bytes32(0), "Nothing submitted");
        require(releasedShares >= KEY_THRESHOLD, "Too few shares");
        require(
            commitmentOf(owner, solver, value, fee, instructions, salt) == commitment,
            "Not what was encrypted"
        );
        commitment = bytes32(0);
        _execute(solver, value, fee, instructions);
    }

//threshold]
//[committed
    /// @notice The commitment of an execution
    /// @dev Calculate it off-chain: a node that is asked learns what it hides
    function commitmentOf(
        address sender,
        address solver,
        uint256 value,
        uint256 fee,
        bytes calldata instructions,
        bytes32 salt
    ) public view returns (bytes32) {
        return keccak256(
            abi.encode(block.chainid, address(this), sender, solver, value, fee, instructions, salt)
        );
    }

//committed]
//[auction
    struct Bid {
        address bidder;
        address solver;
        uint256 fee;
        bytes instructions;
        bool spent;
    }

    /// @notice Blocks in which bids are taken; their order in them does not count
    uint256 public constant AUCTION_BLOCKS = 50;
    /// @notice Blocks after the auction before bidders can have it closed
    uint256 public constant SETTLEMENT_BLOCKS = 7200;
    uint256 public constant MAX_BIDS = 32;
    /// @notice Gas that a solver gets
    uint256 public constant SOLVER_GAS = __SOLVER_GAS__;
    /// @dev What surrounds the call of the solver
    uint256 private constant EXECUTION_GAS = SOLVER_GAS + SOLVER_GAS / 32 + 600_000;

    uint256 public auctionCount;
    /// @notice Last block of the current auction, 0 without one
    uint256 public auctionEnd;
    uint256 public auctionValue;
    /// @notice What a bidder deposits, and loses when its solver fails
    uint256 public bond;
    Bid[] public bids;
    /// @notice Ether that accounts can withdraw
    mapping(address => uint256) public refunds;
    uint256 private owed;

    event AuctionStarted(uint256 indexed auction, uint256 value, uint256 bond, uint256 lastBlock);
    event BidMade(uint256 indexed auction, address indexed bidder, address solver, uint256 fee);
    event BidFailed(uint256 indexed auction, address indexed bidder);
    event AuctionClosed(uint256 indexed auction);

    /// @notice Let solvers bid for the execution
    /// @param value Wei that the solver is given
    /// @param newBond Wei that each bidder deposits
    function startAuction(uint256 value, uint256 newBond) external onlyOwner {
        require(intent.status == IntentStatus.Pending, "Intent not pending");
        require(auctionEnd == 0, "Auction running");
        require(newBond > 0, "Bond required");
        auctionCount++;
        auctionEnd = block.number + AUCTION_BLOCKS;
        auctionValue = value;
        bond = newBond;
        emit AuctionStarted(auctionCount, value, newBond, auctionEnd);
    }

    /// @notice Offer to have the outcome brought about for `fee` wei
    /// @dev When there are too many bids, a lower one replaces the highest
    function submitBid(address solver, uint256 fee, bytes calldata instructions) external payable {
        require(auctionEnd != 0 && block.number <= auctionEnd, "No auction");
        require(msg.value == bond, "Wrong bond");
        require(fee <= auctionValue * MAX_FEE_BPS / 10_000, "Fee too high");
        require(solver.code.length > 0, "Solver has no code");
        require(instructions.length <= 4096, "Instructions too long");
        uint256 highest = 0;
        for (uint256 i = 0; i < bids.length; i++) {
            require(bids[i].bidder != msg.sender, "One bid each");
            if (_before(highest, i)) {
                highest = i;
            }
        }
        owed += bond;
        Bid memory entry = Bid(msg.sender, solver, fee, instructions, false);
        if (bids.length < MAX_BIDS) {
            bids.push(entry);
        } else {
            require(fee < bids[highest].fee, "Not a better bid");
            refunds[bids[highest].bidder] += bond;
            bids[highest] = entry;
        }
        emit BidMade(auctionCount, msg.sender, solver, fee);
    }

    /// @notice Execute the lowest bid. Anybody may, once the auction is over
    /// @dev When its solver fails, its bond goes to the owner, and the next call tries the
    /// next bid
    function settleAuction() external nonReentrant {
        require(auctionEnd != 0 && block.number > auctionEnd, "Auction not over");
        uint256 best = _best();
        if (best == bids.length) {
            _closeAuction();
            return;
        }
        // What is not the fault of the solver must not cost its bond.
        _requireReady(auctionValue, bids[best].fee);
        require(gasleft() > EXECUTION_GAS + EXECUTION_GAS / 32 + 100_000, "More gas needed");
        bids[best].spent = true;
        address bidder = bids[best].bidder;
        try this.executeBid{gas: EXECUTION_GAS}(best) {
            refunds[bidder] += bond;
            _closeAuction();
        } catch {
            refunds[owner] += bond;
            emit BidFailed(auctionCount, bidder);
        }
    }

    /// @dev The call that `settleAuction` can catch
    function executeBid(uint256 index) external {
        require(msg.sender == address(this), "Internal only");
        Bid memory chosen = bids[index];
        _execute(chosen.solver, auctionValue, chosen.fee, chosen.instructions);
    }

    /// @notice Give the bonds back when the auction was not settled in time
    function closeAuction() external nonReentrant {
        require(
            auctionEnd != 0 && block.number > auctionEnd + SETTLEMENT_BLOCKS,
            "Can still be settled"
        );
        _closeAuction();
    }

    /// @notice Withdraw a bond that was given back
    function claimRefund() external nonReentrant {
        uint256 amount = refunds[msg.sender];
        require(amount > 0, "Nothing to claim");
        refunds[msg.sender] = 0;
        owed -= amount;
        _send(msg.sender, amount);
    }

    function bidCount() external view returns (uint256) {
        return bids.length;
    }

    /// @dev Whether bid `a` is served before bid `b`: the lower fee, and between equal ones a
    /// lot that does not depend on who came first
    function _before(uint256 a, uint256 b) private view returns (bool) {
        if (bids[a].fee != bids[b].fee) {
            return bids[a].fee < bids[b].fee;
        }
        return keccak256(abi.encode(auctionCount, bids[a].bidder))
            < keccak256(abi.encode(auctionCount, bids[b].bidder));
    }

    function _best() private view returns (uint256 best) {
        best = bids.length;
        for (uint256 i = 0; i < bids.length; i++) {
            if (!bids[i].spent && (best == bids.length || _before(i, best))) {
                best = i;
            }
        }
    }

    function _closeAuction() private {
        for (uint256 i = 0; i < bids.length; i++) {
            if (!bids[i].spent) {
                refunds[bids[i].bidder] += bond;
            }
        }
        delete bids;
        auctionEnd = 0;
        emit AuctionClosed(auctionCount);
    }

//auction]
    /// @notice Give up the intent, and take back the ether
    function cancelIntent() external onlyOwner nonReentrant {
        require(intent.status == IntentStatus.Pending, "Cannot cancel");
//[auction
        require(auctionEnd == 0, "Auction running");
//auction]
        intent.status = IntentStatus.Cancelled;
        emit IntentCancelled(intent.id);
        _send(owner, _available());
    }

    /// @notice Take the ether that is left when the intent is completed or cancelled
    function withdraw() external onlyOwner nonReentrant {
        require(intent.status != IntentStatus.Pending, "Intent pending");
        _send(owner, _available());
    }

    function _available() private view returns (uint256) {
//[auction
        return address(this).balance - owed;
//auction]
//[!auction
        return address(this).balance;
//!auction]
    }

    function _requireReady(uint256 value, uint256 fee) private view {
        require(intent.status == IntentStatus.Pending, "Intent not pending");
        require(block.timestamp <= intent.deadline, "Intent expired");
        require(fee <= value * MAX_FEE_BPS / 10_000, "Fee too high");
        require(_available() >= value + fee, "Not enough ether");
        require(checkPreconditions(), "Preconditions not met");
//[post
        // Nobody is paid for what is there already.
        require(!checkPostconditions(), "Outcome already there");
//post]
    }

    function _execute(address solver, uint256 value, uint256 fee, bytes memory instructions) private {
        _requireReady(value, fee);
        require(solver.code.length > 0, "Solver has no code");
        intent.status = IntentStatus.Completed;
        intent.solver = solver;
        intent.solverFee = fee;
//[measured
        uint256 rest = address(this).balance - value;
//measured]
//[soft_gas
        uint256 gasBefore = gasleft();
//soft_gas]
        IIntentSolver(solver).solve{value: value__GAS__}(intentId, instructions);
//[soft_gas
        uint256 gasUsed = gasBefore - gasleft();
        if (gasUsed > MAX_GAS) {
            emit ConstraintMissed("MaxGasCost", gasUsed);
        }
//soft_gas]
//[measured
        uint256 output = address(this).balance - rest;
//measured]
//[hard_output
        require(output >= MIN_OUTPUT, "Output too small");
//hard_output]
//[soft_output
        if (output < MIN_OUTPUT) {
            emit ConstraintMissed("MinOutput", output);
        }
//soft_output]
        _send(solver, fee);
        require(checkPostconditions(), "Postconditions not met");
        emit IntentCompleted(intent.id, solver, fee, block.timestamp);
    }

    function _send(address to, uint256 amount) private {
        if (amount > 0) {
            (bool sent, ) = to.call{value: amount}("");
            require(sent, "Transfer failed");
        }
    }
}
