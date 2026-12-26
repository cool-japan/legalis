/// @title __NAME__
/// @notice A parameter that adapts itself: __RULE__
/// @dev Between two adaptations pass at least UPDATE_FREQUENCY blocks
contract __NAME__ __BASES__{
    string public parameterName = "__PARAMETER__";
    uint256 public constant INITIAL_VALUE = __INITIAL__;
    uint256 public constant MIN_VALUE = __MINIMUM__;
    uint256 public constant MAX_VALUE = __MAXIMUM__;
    uint256 public constant UPDATE_FREQUENCY = __FREQUENCY__;

    uint256 public currentValue = INITIAL_VALUE;
    uint256 public lastUpdateBlock = block.number;

    struct ParameterHistory {
        uint256 value;
        uint256 blockNumber;
        uint256 timestamp;
    }

    ParameterHistory[] public history;
__STATE__
    event ParameterUpdated(uint256 oldValue, uint256 newValue, uint256 blockNumber);

    constructor(__PARAMETERS__) __INITIALIZERS__{
__SETUP__        history.push(ParameterHistory(INITIAL_VALUE, block.number, block.timestamp));
    }

    /// @notice Adapt the parameter; anyone can call this when it is due
    function adaptParameter() external {
        require(canUpdate(), "Too soon");
        uint256 newValue = calculateAdaptation();
        lastUpdateBlock = block.number;
__RESET__        if (newValue != currentValue) {
            emit ParameterUpdated(currentValue, newValue, block.number);
            currentValue = newValue;
            history.push(ParameterHistory(newValue, block.number, block.timestamp));
        }
    }

    /// @notice The value that an adaptation would give now, within the limits
    function calculateAdaptation() public view returns (uint256 value) {
__CALCULATION__        if (value < MIN_VALUE) return MIN_VALUE;
        if (value > MAX_VALUE) return MAX_VALUE;
    }
__FUNCTIONS__
    /// @notice Get parameter history
    function getHistory() external view returns (ParameterHistory[] memory) {
        return history;
    }

    /// @notice Whether an adaptation is due
    function canUpdate() public view returns (bool) {
        return block.number >= lastUpdateBlock + UPDATE_FREQUENCY;
    }
}
