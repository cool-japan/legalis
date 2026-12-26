import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

/// @dev The interface of a Chainlink price feed
interface AggregatorV3Interface {
    function decimals() external view returns (uint8);

    function latestRoundData() external view returns (
        uint80 roundId,
        int256 answer,
        uint256 startedAt,
        uint256 updatedAt,
        uint80 answeredInRound
    );
}

/// @notice Exchanges tokens: an adapter to the exchange of your choice
/// @dev It takes at most `amountIn` with transferFrom, and sends the other token to the caller
interface IExchange {
    function swap(address tokenIn, address tokenOut, uint256 amountIn, uint256 minAmountOut) external;
}

/// @title __NAME__
/// @notice A treasury whose shares follow a model within fixed limits
/// @dev The model runs off-chain, and an account with AI_ORACLE_ROLE sends the shares that it
/// wants. The contract calculates the swaps, and holds each to the prices of the feeds
contract __NAME__ is AccessControl, ReentrancyGuard {
    using SafeERC20 for IERC20Metadata;

    bytes32 public constant TREASURY_MANAGER_ROLE = keccak256("TREASURY_MANAGER_ROLE");
    bytes32 public constant AI_ORACLE_ROLE = keccak256("AI_ORACLE_ROLE");

    string public treasuryName = "__TREASURY__";
    /// @notice What the model was asked for; the contract does not interpret it
    string public constant STRATEGY = "__STRATEGY__";
    uint256 public constant ASSET_COUNT = __COUNT__;
    /// @notice Most of the value that one rebalancing moves, in percent
    uint256 public constant RISK_TOLERANCE = __RISK__;
    /// @notice Blocks between two rebalancings
    uint256 public constant REBALANCING_FREQUENCY = __FREQUENCY__;
    /// @notice How far below the price of the feeds a swap may stay, in basis points
    uint256 public constant MAX_SLIPPAGE_BPS = 100;

    IERC20Metadata[ASSET_COUNT] public tokens;
    AggregatorV3Interface[ASSET_COUNT] public feeds;
    /// @dev One whole token in its units
    uint256[ASSET_COUNT] private units;
    /// @dev What gives the price of a feed 18 decimals
    uint256[ASSET_COUNT] private scales;
    /// @notice Age in seconds from which a price is refused
    uint256 public immutable maxPriceAge;
    IExchange public immutable exchange;
    /// @notice Shares that the model asked for last, in basis points
    uint256[ASSET_COUNT] public targetShares;
    uint256 public lastRebalancing;
//[emergency
    /// @notice Set by an emergency withdrawal, until an admin resumes
    bool public halted;
//emergency]
//[targets
    uint256 public constant PERFORMANCE_TARGET_COUNT = __TARGET_COUNT__;

    struct Period {
        uint256 startedIn;
        /// @dev Value at the start less `contributed` at the start
        int256 offset;
    }

    Period[PERFORMANCE_TARGET_COUNT] private periods;
    /// @dev Value of what was deposited less that of what was spent
    int256 private contributed;

    event PerformanceChecked(uint256 indexed target, bool met, uint256 value, uint256 invested);
//targets]

    event Deposited(address indexed from, uint256 indexed asset, uint256 amount);
    event Spent(address indexed to, uint256 indexed asset, uint256 amount);
    event AllocationAdjusted(address indexed asset, uint256 newShare);
    event Swapped(address indexed tokenIn, address indexed tokenOut, uint256 amountIn, uint256 amountOut);
    event Rebalanced(uint256 blockNumber, uint256 moved, uint256 totalValue);
//[emergency
    event EmergencyWithdrawal(address indexed to, address indexed asset, uint256 amount);
    event Resumed();
//emergency]

    /// @param assetTokens The tokens for: __ASSETS__
    /// @param priceFeeds Their price feeds, all in the same currency
    constructor(
        IERC20Metadata[ASSET_COUNT] memory assetTokens,
        AggregatorV3Interface[ASSET_COUNT] memory priceFeeds,
        uint256 priceAge,
        IExchange exchangeAdapter
    ) {
        require(priceAge > 0, "Invalid price age");
        require(address(exchangeAdapter).code.length > 0, "Exchange required");
        for (uint256 i = 0; i < ASSET_COUNT; i++) {
            require(address(assetTokens[i]).code.length > 0, "Token required");
            require(address(priceFeeds[i]).code.length > 0, "Price feed required");
            for (uint256 j = 0; j < i; j++) {
                require(assetTokens[i] != assetTokens[j], "Token used twice");
            }
            uint256 feedDecimals = priceFeeds[i].decimals();
            uint256 tokenDecimals = assetTokens[i].decimals();
            require(feedDecimals <= 18 && tokenDecimals <= 18, "Unsupported decimals");
            units[i] = 10 ** tokenDecimals;
            scales[i] = 10 ** (18 - feedDecimals);
        }
        tokens = assetTokens;
        feeds = priceFeeds;
        maxPriceAge = priceAge;
        exchange = exchangeAdapter;
        lastRebalancing = block.number;
//[targets
        for (uint256 i = 0; i < PERFORMANCE_TARGET_COUNT; i++) {
            periods[i].startedIn = block.number;
        }
//targets]
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(TREASURY_MANAGER_ROLE, msg.sender);
    }

    /// @notice The asset type at a place
    function assetName(uint256 asset) external pure returns (string memory) {
__NAMES__        revert("Invalid asset");
    }

    /// @notice Least and greatest share of an asset, in percent
    function limitsOf(uint256 asset) public pure returns (uint256 minimum, uint256 maximum) {
__LIMITS__        revert("Invalid asset");
    }

    /// @notice The price of a whole token, with 18 decimals
    function priceOf(uint256 asset) public view returns (uint256) {
        (, int256 answer, , uint256 updatedAt, ) = feeds[asset].latestRoundData();
        require(answer > 0 && answer <= int256(uint256(type(uint96).max)), "Invalid price");
        require(
            updatedAt <= block.timestamp && block.timestamp - updatedAt <= maxPriceAge,
            "Stale price"
        );
        return uint256(answer) * scales[asset];
    }

    /// @notice The value of an amount of an asset, with 18 decimals
    function valueOf(uint256 asset, uint256 amount) public view returns (uint256) {
        return Math.mulDiv(amount, priceOf(asset), units[asset]);
    }

    function getTotalValue() public view returns (uint256 total) {
        for (uint256 i = 0; i < ASSET_COUNT; i++) {
            total += valueOf(i, tokens[i].balanceOf(address(this)));
        }
    }

    /// @notice Bring in an amount of an asset
//[targets
    /// @dev What arrives in another way counts as growth
//targets]
    function deposit(uint256 asset, uint256 amount) external nonReentrant {
        require(asset < ASSET_COUNT, "Invalid asset");
        uint256 before = tokens[asset].balanceOf(address(this));
        tokens[asset].safeTransferFrom(msg.sender, address(this), amount);
        uint256 received = tokens[asset].balanceOf(address(this)) - before;
        require(received > 0, "Nothing received");
//[targets
        contributed += int256(valueOf(asset, received));
//targets]
        emit Deposited(msg.sender, asset, received);
    }

    /// @notice Pay from the treasury
    function spend(uint256 asset, address to, uint256 amount)
        external
        onlyRole(TREASURY_MANAGER_ROLE)
        nonReentrant
    {
        require(asset < ASSET_COUNT, "Invalid asset");
        require(to != address(0), "Recipient required");
//[targets
        contributed -= int256(valueOf(asset, amount));
//targets]
        emit Spent(to, asset, amount);
        tokens[asset].safeTransfer(to, amount);
    }

    /// @notice Move the assets towards shares that the model wants
    /// @param targets Shares in basis points, one per asset, 10000 together
    /// @dev When more than `RISK_TOLERANCE` percent of the value would have to move, every
    /// asset goes the same part of its way
    function executeRebalancing(uint256[ASSET_COUNT] calldata targets)
        external
        onlyRole(AI_ORACLE_ROLE)
        nonReentrant
    {
//[emergency
        require(!halted, "Halted");
//emergency]
        require(
            block.number >= lastRebalancing + REBALANCING_FREQUENCY,
            "Rebalancing interval not elapsed"
        );
        _setTargets(targets);
        lastRebalancing = block.number;
        uint256 total = getTotalValue();
        require(total > 0, "Treasury is empty");
        uint256 moved = _rebalance(targets, total);
        emit Rebalanced(block.number, moved, getTotalValue());
    }

    function _setTargets(uint256[ASSET_COUNT] calldata targets) private {
        uint256 sum = 0;
        for (uint256 i = 0; i < ASSET_COUNT; i++) {
            (uint256 minimum, uint256 maximum) = limitsOf(i);
            require(
                targets[i] >= minimum * 100 && targets[i] <= maximum * 100,
                "Share outside its limits"
            );
            sum += targets[i];
            emit AllocationAdjusted(address(tokens[i]), targets[i]);
        }
        require(sum == 10_000, "Shares do not add up");
        targetShares = targets;
    }

    function _rebalance(uint256[ASSET_COUNT] calldata targets, uint256 total)
        private
        returns (uint256 moved)
    {
        // Value to sell and to buy of each asset
        uint256[ASSET_COUNT] memory excess;
        uint256[ASSET_COUNT] memory missing;
        uint256 toSell = 0;
        for (uint256 i = 0; i < ASSET_COUNT; i++) {
            uint256 value = valueOf(i, tokens[i].balanceOf(address(this)));
            uint256 wanted = Math.mulDiv(total, targets[i], 10_000);
            if (value > wanted) {
                excess[i] = value - wanted;
                toSell += excess[i];
            } else {
                missing[i] = wanted - value;
            }
        }
        uint256 most = Math.mulDiv(total, RISK_TOLERANCE, 100);
        if (toSell > most) {
            for (uint256 i = 0; i < ASSET_COUNT; i++) {
                excess[i] = Math.mulDiv(excess[i], most, toSell);
                missing[i] = Math.mulDiv(missing[i], most, toSell);
            }
        }
        uint256 from = 0;
        uint256 to = 0;
        while (from < ASSET_COUNT && to < ASSET_COUNT) {
            if (excess[from] == 0) {
                from++;
            } else if (missing[to] == 0) {
                to++;
            } else {
                uint256 value = Math.min(excess[from], missing[to]);
                excess[from] -= value;
                missing[to] -= value;
                moved += _swap(from, to, value);
            }
        }
    }

    /// @dev Returns the value that was sold
    function _swap(uint256 from, uint256 to, uint256 value) private returns (uint256) {
        uint256 amountIn = Math.mulDiv(value, units[from], priceOf(from));
        uint256 sold = valueOf(from, amountIn);
        uint256 fair = Math.mulDiv(sold, units[to], priceOf(to));
        // Less than a unit of a token is not worth a swap.
        if (amountIn == 0 || fair == 0) return 0;
        uint256 least = Math.mulDiv(fair, 10_000 - MAX_SLIPPAGE_BPS, 10_000, Math.Rounding.Ceil);
        IERC20Metadata tokenIn = tokens[from];
        IERC20Metadata tokenOut = tokens[to];
        uint256 inBefore = tokenIn.balanceOf(address(this));
        uint256 outBefore = tokenOut.balanceOf(address(this));
        tokenIn.forceApprove(address(exchange), amountIn);
        exchange.swap(address(tokenIn), address(tokenOut), amountIn, least);
        tokenIn.forceApprove(address(exchange), 0);
        require(tokenIn.balanceOf(address(this)) >= inBefore - amountIn, "Too much taken");
        uint256 received = tokenOut.balanceOf(address(this)) - outBefore;
        require(received >= least, "Worse than the price feeds");
        emit Swapped(address(tokenIn), address(tokenOut), amountIn, received);
        return sold;
    }

//[targets
    /// @notice The growth in percent times 100 that a target asks for, and in how many blocks
    function performanceTarget(uint256 target)
        public
        pure
        returns (string memory name, uint256 growthBps, uint256 timeframe)
    {
__TARGETS__        revert("Invalid target");
    }

    /// @notice Compare the value with a target when its time is over, and start the next period
    /// @dev Anybody may call it. What was deposited or spent in the period is no growth. The
    /// growth is that until the call: a late one measures a longer time
    function checkPerformance(uint256 target) external nonReentrant returns (bool met) {
//[emergency
        // What was withdrawn had no price, and would look like a loss.
        require(!halted, "Halted");
//emergency]
        (, uint256 growthBps, uint256 timeframe) = performanceTarget(target);
        Period storage period = periods[target];
        require(block.number >= period.startedIn + timeframe, "Period not over");
        uint256 value = getTotalValue();
        int256 net = period.offset + contributed;
        uint256 invested = net > 0 ? uint256(net) : 0;
        met = invested > 0 && value >= invested + Math.mulDiv(invested, growthBps, 10_000);
        period.startedIn = block.number;
        period.offset = int256(value) - contributed;
        emit PerformanceChecked(target, met, value, invested);
    }

//targets]
//[emergency
    /// @notice Take assets out without looking at prices, and stop rebalancing
    function emergencyWithdraw(uint256 asset, address to, uint256 amount)
        external
        onlyRole(TREASURY_MANAGER_ROLE)
        nonReentrant
    {
        require(asset < ASSET_COUNT, "Invalid asset");
        require(to != address(0), "Recipient required");
        halted = true;
        emit EmergencyWithdrawal(to, address(tokens[asset]), amount);
        tokens[asset].safeTransfer(to, amount);
    }

    /// @notice Go on after an emergency
//[targets
    /// @dev What was withdrawn had no price, so the periods of all targets start again
//targets]
    function resume() external onlyRole(DEFAULT_ADMIN_ROLE) {
        require(halted, "Not halted");
        halted = false;
//[targets
        contributed = int256(getTotalValue());
        for (uint256 i = 0; i < PERFORMANCE_TARGET_COUNT; i++) {
            periods[i] = Period(block.number, 0);
        }
//targets]
        emit Resumed();
    }
//emergency]
}
