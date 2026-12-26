import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";

/// @title __NAME__
/// @notice Access by reputation, which fades unless it is renewed
/// @dev A score loses `DECAY_RATE` percent in every `UPDATE_FREQUENCY` blocks. Nobody has to
/// trigger that: every function calculates the score of its own block
contract __NAME__ is AccessControl {
    bytes32 public constant REPUTATION_MANAGER_ROLE = keccak256("REPUTATION_MANAGER_ROLE");

    string public systemName = "__SYSTEM__";
    /// @notice Percent that a score loses per period
    uint256 public constant DECAY_RATE = __DECAY__;
    /// @notice Blocks of a period
    uint256 public constant UPDATE_FREQUENCY = __FREQUENCY__;
    uint256 public constant TIER_COUNT = __TIER_COUNT__;
    /// @dev A point in the unit of the stored scores
    uint256 private constant POINT = 1e18;

    struct Entry {
        /// @dev In parts of a point, as of `updatedIn`
        uint256 score;
        /// @dev Block in which the current period began
        uint256 updatedIn;
    }

    mapping(address => Entry) private entries;

    event ReputationUpdated(address indexed user, uint64 newScore, uint8 tier);
//[slashing
    event ReputationSlashed(address indexed user, uint64 amountSlashed);
//slashing]
    event TierChanged(address indexed user, uint8 oldTier, uint8 newTier);
//[metrics
    uint256 public constant METRIC_COUNT = __METRIC_COUNT__;

    event ReputationAwarded(address indexed user, uint256 indexed metric, uint64 points);
//metrics]

    constructor() {
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(REPUTATION_MANAGER_ROLE, msg.sender);
    }

//[metrics
    /// @notice Add points of a metric; they count with its weight
    function awardReputation(address user, uint256 metric, uint64 points)
        external
        onlyRole(REPUTATION_MANAGER_ROLE)
    {
        (, uint256 weight, ) = getMetric(metric);
        (uint256 score, uint256 updatedIn) = _current(user);
        emit ReputationAwarded(user, metric, points);
        score += uint256(points) * POINT * weight / 100;
        _set(user, score, updatedIn);
    }

    /// @notice A metric, its weight in percent, and how its points are found off-chain
    function getMetric(uint256 metric)
        public
        pure
        returns (string memory name, uint256 weight, string memory method)
    {
__METRICS__        revert("Invalid metric");
    }

//metrics]
//[!metrics
    /// @notice Set the score of an account
    function updateReputation(address user, uint64 newScore) external onlyRole(REPUTATION_MANAGER_ROLE) {
        (, uint256 updatedIn) = _current(user);
        _set(user, uint256(newScore) * POINT, updatedIn);
    }

//!metrics]
//[slashing
    /// @notice Take points from an account, at most all that it has now
    function slashReputation(address user, uint64 amount) external onlyRole(REPUTATION_MANAGER_ROLE) {
        (uint256 score, uint256 updatedIn) = _current(user);
        uint256 slashed = uint256(amount) * POINT;
        if (slashed > score) {
            slashed = score;
        }
        emit ReputationSlashed(user, uint64(slashed / POINT));
        _set(user, score - slashed, updatedIn);
    }

//slashing]
    /// @notice The score and the tier of an account now
    function getReputation(address user) external view returns (uint64 score, uint8 tier) {
        (uint256 current, ) = _current(user);
        return (uint64(current / POINT), _tierOf(current));
    }

    /// @notice Whether an account has at least a tier now
    function hasAccess(address user, uint8 requiredTier) external view returns (bool) {
        (uint256 current, ) = _current(user);
        return _tierOf(current) >= requiredTier;
    }

//[permissions
    /// @notice Whether the tier of an account, or a lower one, grants a permission now
    function hasPermission(address user, string calldata permission) external view returns (bool) {
        (uint256 current, ) = _current(user);
        uint8 tier = _tierOf(current);
        bytes32 key = keccak256(bytes(permission));
__PERMISSIONS__        return false;
    }

//permissions]
    /// @notice The name and the least score of a tier; the lowest one is 1
    function getTier(uint8 tier) external pure returns (string memory name, uint64 minReputation) {
__TIER_TEXTS__        revert("Invalid tier");
    }

    function _tierOf(uint256 score) private pure returns (uint8) {
__TIERS__        return 0;
    }

    /// @dev The score now, in parts of a point, and the block in which the current period began
    function _current(address user) private view returns (uint256 score, uint256 updatedIn) {
        Entry storage entry = entries[user];
        if (entry.updatedIn == 0) return (0, block.number);
//[decay
        uint256 elapsed = (block.number - entry.updatedIn) / UPDATE_FREQUENCY;
        score = entry.score * _power((100 - DECAY_RATE) * POINT / 100, elapsed) / POINT;
        // The part of a period that has passed is kept.
        updatedIn = entry.updatedIn + elapsed * UPDATE_FREQUENCY;
//decay]
//[!decay
        return (entry.score, block.number);
//!decay]
    }

//[decay
    /// @dev `base` to the power of `exponent`, both sides in parts of 1e18, rounded down
    function _power(uint256 base, uint256 exponent) private pure returns (uint256 result) {
        result = POINT;
        while (exponent > 0 && result > 0) {
            if (exponent & 1 == 1) {
                result = result * base / POINT;
            }
            base = base * base / POINT;
            exponent >>= 1;
        }
    }

//decay]
    function _set(address user, uint256 score, uint256 updatedIn) private {
        uint256 most = uint256(type(uint64).max) * POINT;
        if (score > most) {
            score = most;
        }
        (uint256 before, ) = _current(user);
        uint8 oldTier = _tierOf(before);
        uint8 newTier = _tierOf(score);
        entries[user] = Entry(score, updatedIn);
        emit ReputationUpdated(user, uint64(score / POINT), newTier);
        if (newTier != oldTier) {
            emit TierChanged(user, oldTier, newTier);
        }
    }
}
