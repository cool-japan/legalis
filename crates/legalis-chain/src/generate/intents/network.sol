/// @title __NAME__
/// @notice The solvers of a network: who they are, what they ask for an intent, how they did
/// @dev The registry admits solvers. The settlement opens intents, chooses among the offers and
/// says what became of them; reputation follows that and nothing else
contract __NAME__ {
    struct Solver {
        address solverAddress;
        uint256 reputation;
        uint256 totalIntents;
        uint256 successfulIntents;
        bool active;
    }

    enum IntentStatus { Unknown, Open, Matched, Succeeded, Failed, Withdrawn }

    struct Intent {
        IntentStatus status;
        address solver;
        uint256 fee;
        /// @dev Last second for offers
        uint256 offersUntil;
//[sealed
        /// @dev Last second to reveal them
        uint256 revealsUntil;
//sealed]
    }

    uint256 public constant FIRST_REPUTATION = 100;
    uint256 public constant REWARD = 10;
    uint256 public constant PENALTY = 20;

    mapping(address => Solver) public solvers;
    mapping(bytes32 => Intent) public intents;
    /// @notice What a solver asks for an intent, in wei plus 1; 0 without an offer
    mapping(bytes32 => mapping(address => uint256)) public offers;
//[sealed
    /// @notice Hashes of offers that nobody can read yet
    mapping(bytes32 => mapping(address => bytes32)) public sealedOffers;
//sealed]
    /// @notice Wei that accounts can withdraw
    mapping(address => uint256) public credits;
//[chains
    /// @notice Hashes of the names of the chains that intents can be for
    mapping(bytes32 => bool) public supportedChain;
//chains]

    /// @notice Admits and removes solvers
    address public immutable registry;
    /// @notice Opens intents, chooses their solvers and says what became of them
    address public immutable settlement;

    event SolverRegistered(address indexed solver);
    event SolverDeactivated(address indexed solver);
    event IntentOpened(bytes32 indexed intentId, string chain, uint256 offersUntil);
//[sealed
    event OfferSealed(bytes32 indexed intentId, address indexed solver, bytes32 sealedOffer);
//sealed]
    event OfferMade(bytes32 indexed intentId, address indexed solver, uint256 fee);
    event IntentMatched(bytes32 indexed intentId, address indexed solver, uint256 fee);
    event IntentSettled(bytes32 indexed intentId, address indexed solver, bool success);
    event IntentWithdrawn(bytes32 indexed intentId);

    modifier onlySettlement() {
        require(msg.sender == settlement, "Only the settlement");
        _;
    }

    constructor(__PARAMETERS__) {
        address registryAddress = __REGISTRY__;
        address settlementAddress = __SETTLEMENT__;
        require(registryAddress != address(0) && settlementAddress != address(0), "Address required");
        registry = registryAddress;
        settlement = settlementAddress;
__CHAINS__    }

    /// @notice Admit a solver. One that comes back keeps its reputation
    function registerSolver(address solver) external {
        require(msg.sender == registry, "Only the registry");
        require(solver != address(0), "Solver required");
        Solver storage entry = solvers[solver];
        require(!entry.active, "Already registered");
        if (entry.solverAddress == address(0)) {
            entry.solverAddress = solver;
            entry.reputation = FIRST_REPUTATION;
        }
        entry.active = true;
        emit SolverRegistered(solver);
    }

    /// @notice Stop taking offers of a solver; a solver can stop by itself
    function deactivateSolver(address solver) external {
        require(msg.sender == registry || msg.sender == solver, "Not authorized");
        require(solvers[solver].active, "Not registered");
        solvers[solver].active = false;
        emit SolverDeactivated(solver);
    }

    /// @notice Ask the solvers for offers
//[sealed
    /// @param offerSeconds Seconds in which sealed offers are taken, and again to reveal them
//sealed]
//[!sealed
    /// @param offerSeconds Seconds in which offers are taken
//!sealed]
    function openIntent(bytes32 intentId, string calldata chain, uint256 offerSeconds) external onlySettlement {
        require(intents[intentId].status == IntentStatus.Unknown, "Intent known");
        require(offerSeconds > 0 && offerSeconds <= 30 days, "Invalid period");
//[chains
        require(supportedChain[keccak256(bytes(chain))], "Chain not supported");
//chains]
        Intent storage intent = intents[intentId];
        intent.status = IntentStatus.Open;
        intent.offersUntil = block.timestamp + offerSeconds;
//[sealed
        intent.revealsUntil = intent.offersUntil + offerSeconds;
//sealed]
        emit IntentOpened(intentId, chain, intent.offersUntil);
    }

//[sealed
    /// @notice Make an offer that others cannot read, and so not undercut
    /// @param sealedOffer keccak256(abi.encode(chain id, this contract, intentId, solver, fee, salt))
    function sealOffer(bytes32 intentId, bytes32 sealedOffer) external {
        require(solvers[msg.sender].active, "Solver not active");
        require(intents[intentId].status == IntentStatus.Open, "Intent not open");
        require(block.timestamp <= intents[intentId].offersUntil, "Too late");
        require(sealedOffer != bytes32(0), "Empty offer");
        sealedOffers[intentId][msg.sender] = sealedOffer;
        emit OfferSealed(intentId, msg.sender, sealedOffer);
    }

    /// @notice Open a sealed offer; what is not opened does not count
    function revealOffer(bytes32 intentId, uint256 fee, bytes32 salt) external {
        Intent storage intent = intents[intentId];
        require(intent.status == IntentStatus.Open, "Intent not open");
        require(block.timestamp > intent.offersUntil, "Too early");
        require(block.timestamp <= intent.revealsUntil, "Too late");
        require(
            sealedOffers[intentId][msg.sender]
                == keccak256(abi.encode(block.chainid, address(this), intentId, msg.sender, fee, salt)),
            "Not what was sealed"
        );
        _offer(intentId, fee);
    }

//sealed]
//[!sealed
    /// @notice Offer to carry out an intent for `fee` wei; replaces an earlier offer
    function offer(bytes32 intentId, uint256 fee) external {
        require(solvers[msg.sender].active, "Solver not active");
        require(intents[intentId].status == IntentStatus.Open, "Intent not open");
        require(block.timestamp <= intents[intentId].offersUntil, "Too late");
        _offer(intentId, fee);
    }

//!sealed]
    /// @notice Give an intent to a solver that made an offer, and deposit the fee
    function matchIntent(bytes32 intentId, address solver) external payable onlySettlement {
        Intent storage intent = intents[intentId];
        require(intent.status == IntentStatus.Open, "Intent not open");
//[sealed
        require(block.timestamp > intent.revealsUntil, "Offers still open");
//sealed]
//[!sealed
        require(block.timestamp > intent.offersUntil, "Offers still open");
//!sealed]
        require(solvers[solver].active, "Solver not active");
        uint256 asked = offers[intentId][solver];
        require(asked > 0, "No offer");
        require(msg.value == asked - 1, "Not the fee");
        intent.status = IntentStatus.Matched;
        intent.solver = solver;
        intent.fee = msg.value;
        solvers[solver].totalIntents += 1;
        emit IntentMatched(intentId, solver, msg.value);
    }

    /// @notice Say what became of an intent, once
    /// @param success Whether the settlement found the outcome there
    function settleIntent(bytes32 intentId, bool success) external {
        require(msg.sender == settlement, "Only the settlement");
        Intent storage intent = intents[intentId];
        require(intent.status == IntentStatus.Matched, "Intent not matched");
        Solver storage solver = solvers[intent.solver];
        if (success) {
            intent.status = IntentStatus.Succeeded;
            solver.successfulIntents += 1;
            solver.reputation += REWARD;
            credits[intent.solver] += intent.fee;
        } else {
            intent.status = IntentStatus.Failed;
            solver.reputation = solver.reputation > PENALTY ? solver.reputation - PENALTY : 0;
            credits[settlement] += intent.fee;
        }
        emit IntentSettled(intentId, intent.solver, success);
    }

    /// @notice Take back an intent that no solver has
    function withdrawIntent(bytes32 intentId) external onlySettlement {
        require(intents[intentId].status == IntentStatus.Open, "Intent not open");
        intents[intentId].status = IntentStatus.Withdrawn;
        emit IntentWithdrawn(intentId);
    }

    /// @notice Withdraw fees that were earned or given back
    function claim(address payable to) external {
        uint256 amount = credits[msg.sender];
        require(amount > 0, "Nothing to claim");
        require(to != address(0), "Recipient required");
        credits[msg.sender] = 0;
        (bool sent, ) = to.call{value: amount}("");
        require(sent, "Transfer failed");
    }

    /// @notice Get solver reputation
    function getSolverReputation(address solver) external view returns (uint256) {
        return solvers[solver].reputation;
    }

    function _offer(bytes32 intentId, uint256 fee) private {
        require(fee < type(uint256).max, "Fee too high");
        offers[intentId][msg.sender] = fee + 1;
        emit OfferMade(intentId, msg.sender, fee);
    }
}
