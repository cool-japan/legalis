/// @title __NAME__
/// @notice Several intents that belong together
/// @dev Order: __ORDER__. __FAILURE__
/// A solver brings each outcome about, and is paid when it is there.
__NOTES__contract __NAME__ {
    enum CompositionStatus { Pending, Executing, Completed, PartiallyCompleted }
    enum IntentStatus { Pending, Completed, Failed }

    /// @notice How one intent is carried out
    struct Step {
        uint256 index;
        /// @dev A contract with the interface IIntentSolver, or 0 for an outcome that is there
        address solver;
        /// @dev Wei that the solver is given, and wei that it is paid afterwards
        uint256 value;
        uint256 fee;
        /// @dev Most gas for the solver
        uint256 gasLimit;
        bytes instructions;
    }

    string public compositionId;
    address public immutable owner;
    uint256 public constant INTENT_COUNT = __COUNT__;
    bool public constant ATOMIC = __ATOMIC__;
    CompositionStatus public status;
    IntentStatus[INTENT_COUNT] public intentStatus;
    bool private entered;

    event CompositionStarted(string id, uint256 intentCount);
    event IntentExecuted(uint256 indexed intentIndex, address indexed solver, uint256 fee);
//[catches
    event IntentFailed(uint256 indexed intentIndex, bytes reason);
//catches]
//[continue
    event IntentSkipped(uint256 indexed intentIndex);
//continue]
    event CompositionCompleted(string id, uint256 completedCount);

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

    constructor() payable {
        owner = msg.sender;
        compositionId = "__ID__";
    }

    receive() external payable {}

//[revert
    /// @notice Carry out all intents, or none
    /// @param steps One step per intent, in an order that `mayRun` allows
    function executeComposition(Step[] calldata steps) external payable onlyOwner nonReentrant {
        require(status == CompositionStatus.Pending, "Invalid status");
        require(steps.length == INTENT_COUNT, "Every intent needs a step");
        status = CompositionStatus.Executing;
        emit CompositionStarted(compositionId, INTENT_COUNT);
        for (uint256 i = 0; i < steps.length; i++) {
            require(mayRun(steps[i].index), "Not its turn");
            _carryOut(steps[i]);
            _completed(steps[i]);
        }
        status = CompositionStatus.Completed;
        emit CompositionCompleted(compositionId, INTENT_COUNT);
    }

//revert]
//[continue
    /// @notice Carry out every intent; one that fails is given up, and the others go on
    /// @param steps One step per intent, in an order that `mayRun` allows
    function executeComposition(Step[] calldata steps) external payable onlyOwner nonReentrant {
        require(status == CompositionStatus.Pending, "Invalid status");
        require(steps.length == INTENT_COUNT, "Every intent needs a step");
        status = CompositionStatus.Executing;
        emit CompositionStarted(compositionId, INTENT_COUNT);
        uint256 completed = 0;
        for (uint256 i = 0; i < steps.length; i++) {
            uint256 index = steps[i].index;
            require(mayRun(index), "Not its turn");
            if (!_needsAreMet(index)) {
                intentStatus[index] = IntentStatus.Failed;
                emit IntentSkipped(index);
            } else if (_tryStep(steps[i])) {
                completed++;
            } else {
                intentStatus[index] = IntentStatus.Failed;
            }
        }
        status = completed == INTENT_COUNT
            ? CompositionStatus.Completed
            : CompositionStatus.PartiallyCompleted;
        emit CompositionCompleted(compositionId, completed);
    }

//continue]
//[partial
    /// @notice Carry out some of the intents. What fails can be tried again
    /// @param steps Steps of open intents, in an order that `mayRun` allows
    function executeComposition(Step[] calldata steps) external payable onlyOwner nonReentrant {
        require(
            status == CompositionStatus.Pending || status == CompositionStatus.Executing,
            "Invalid status"
        );
        require(steps.length > 0, "No steps");
        if (status == CompositionStatus.Pending) {
            status = CompositionStatus.Executing;
            emit CompositionStarted(compositionId, INTENT_COUNT);
        }
        for (uint256 i = 0; i < steps.length; i++) {
            // After a failure, what waits for it stays open.
            if (mayRun(steps[i].index)) {
                _tryStep(steps[i]);
            } else {
                require(intentStatus[steps[i].index] == IntentStatus.Pending, "Intent not pending");
                emit IntentFailed(steps[i].index, "Not its turn");
            }
        }
        (uint256 completed, ) = getProgress();
        if (completed == INTENT_COUNT) {
            status = CompositionStatus.Completed;
            emit CompositionCompleted(compositionId, completed);
        }
    }

    /// @notice Leave the open intents undone
    function finish() external onlyOwner nonReentrant {
        require(status == CompositionStatus.Executing, "Invalid status");
        status = CompositionStatus.PartiallyCompleted;
        (uint256 completed, ) = getProgress();
        emit CompositionCompleted(compositionId, completed);
    }

//partial]
    /// @notice Whether an intent is open and all that come before it are done
//[continue
    /// @dev or failed
//continue]
    function mayRun(uint256 index) public view returns (bool) {
        require(index < INTENT_COUNT, "Invalid index");
        if (intentStatus[index] != IntentStatus.Pending) return false;
        uint256 before = _before(index);
        for (uint256 i = 0; i < INTENT_COUNT; i++) {
            if ((before >> i) & 1 == 1) {
//[continue
                if (intentStatus[i] == IntentStatus.Pending) return false;
//continue]
//[!continue
                if (intentStatus[i] != IntentStatus.Completed) return false;
//!continue]
            }
        }
        return true;
    }

    /// @notice Get completion status
    /// @return completed Number of completed intents
    /// @return total Total number of intents
    function getProgress() public view returns (uint256 completed, uint256 total) {
        for (uint256 i = 0; i < INTENT_COUNT; i++) {
            if (intentStatus[i] == IntentStatus.Completed) {
                completed++;
            }
        }
        total = INTENT_COUNT;
    }

    /// @notice The name of an intent for solvers
    function intentIdOf(uint256 index) public view returns (bytes32) {
        return keccak256(abi.encode(block.chainid, address(this), index));
    }

    /// @notice Take ether that the intents do not need
    function withdraw(uint256 amount) external onlyOwner nonReentrant {
        _send(owner, amount);
    }

    /// @notice The id of an intent
    function intentName(uint256 index) public pure returns (string memory) {
__NAMES__        revert("Invalid index");
    }

    /// @notice Last second for an intent
    function deadlineOf(uint256 index) public pure returns (uint256) {
__DEADLINES__        revert("Invalid index");
    }

    /// @notice Most that the solver of an intent is paid, in basis points of its ether
    function maxFeeBpsOf(uint256 index) public pure returns (uint256) {
__FEES__        revert("Invalid index");
    }

    /// @notice Whether the preconditions of an intent hold now
    function checkPreconditions(uint256 index) public view returns (bool) {
        require(index < INTENT_COUNT, "Invalid index");
__PRECONDITIONS__        return true;
    }

    /// @notice Whether the postconditions of an intent hold now
    function checkPostconditions(uint256 index) public view returns (bool) {
        require(index < INTENT_COUNT, "Invalid index");
__POSTCONDITIONS__        return true;
    }

    /// @dev Whether an intent has postconditions
    function _hasPostconditions(uint256 index) private pure returns (bool) {
        return (uint256(__HAS_POST__) >> index) & 1 == 1;
    }

    /// @dev Bit i is set when intent i comes before this one
    function _before(uint256__BEFORE_INDEX__) private pure returns (uint256) {
__BEFORE__        return 0;
    }

//[continue
    /// @dev Whether the intents that this one asks for were completed
    function _needsAreMet(uint256__NEEDS_INDEX__) private view returns (bool) {
        uint256 needs = 0;
__NEEDS__        for (uint256 i = 0; i < INTENT_COUNT; i++) {
            if ((needs >> i) & 1 == 1 && intentStatus[i] != IntentStatus.Completed) return false;
        }
        return true;
    }

//continue]
//[catches
    function _tryStep(Step calldata step) private returns (bool) {
        // Too little gas would look like a failure of the solver.
        uint256 needed = step.gasLimit + step.gasLimit / 32 + 200_000;
        require(gasleft() > needed + needed / 32 + 100_000, "More gas needed");
        try this.executeStep(step) {
            _completed(step);
            return true;
        } catch (bytes memory reason) {
            emit IntentFailed(step.index, reason);
            return false;
        }
    }

    /// @dev The call that `executeComposition` can catch
    function executeStep(Step calldata step) external {
        require(msg.sender == address(this), "Internal only");
        _carryOut(step);
    }

//catches]
    function _completed(Step calldata step) private {
        intentStatus[step.index] = IntentStatus.Completed;
        emit IntentExecuted(step.index, step.solver, step.fee);
    }

    function _carryOut(Step calldata step) private {
        uint256 index = step.index;
        require(block.timestamp <= deadlineOf(index), "Intent expired");
        require(checkPreconditions(index), "Preconditions not met");
        if (step.solver == address(0)) {
            require(_hasPostconditions(index) && checkPostconditions(index), "Solver required");
            require(step.value == 0 && step.fee == 0, "Nobody to pay");
            return;
        }
        // Nobody is paid for what is there already.
        require(!_hasPostconditions(index) || !checkPostconditions(index), "Outcome already there");
        require(step.solver.code.length > 0, "Solver has no code");
        require(step.fee <= step.value * maxFeeBpsOf(index) / 10_000, "Fee too high");
        require(address(this).balance >= step.value + step.fee, "Not enough ether");
//[gas
        uint256 maxGas = type(uint256).max;
__MAX_GAS__        require(step.gasLimit <= maxGas, "Above the gas limit");
//gas]
//[output
        uint256 rest = address(this).balance - step.value;
//output]
        IIntentSolver(step.solver).solve{value: step.value, gas: step.gasLimit}(
            intentIdOf(index), step.instructions
        );
//[output
        uint256 minOutput = 0;
__MIN_OUTPUT__        require(address(this).balance >= rest + minOutput, "Output too small");
//output]
        _send(step.solver, step.fee);
        require(checkPostconditions(index), "Postconditions not met");
    }

    function _send(address to, uint256 amount) private {
        if (amount > 0) {
            (bool sent, ) = to.call{value: amount}("");
            require(sent, "Transfer failed");
        }
    }
}
