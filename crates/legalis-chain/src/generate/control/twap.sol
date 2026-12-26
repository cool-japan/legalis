/// @dev A price feed of Chainlink, or one with the same interface
interface IPriceFeed {
    function decimals() external view returns (uint8);

    function latestRoundData()
        external
        view
        returns (uint80 roundId, int256 answer, uint256 startedAt, uint256 updatedAt, uint80 answeredInRound);
}

/// @title __NAME__
/// @notice The average price of a feed over the last __WINDOW__ seconds, weighted by time
/// @dev Anybody may call `updatePrice`: the price comes from the feed, not from the caller.
/// Between two observations the earlier price counts.
contract __NAME__ {
    struct Observation {
        uint256 timestamp;
        uint256 price;
//[cumulative
        /// @dev Sum of price times seconds up to `timestamp`
        uint256 cumulativePrice;
//cumulative]
    }

    /// @notice Least seconds between two observations
    uint256 public constant UPDATE_INTERVAL = __INTERVAL__;
    /// @notice Seconds that the average covers
    uint256 public constant WINDOW_SIZE = __WINDOW__;
    /// @notice Least observations that the average rests on
    uint256 public constant MIN_OBSERVATIONS = __MINIMUM__;

    IPriceFeed public immutable feed;
    Observation[] public observations;

    event PriceUpdated(uint256 timestamp, uint256 price);

    constructor(IPriceFeed priceFeed) {
        require(address(priceFeed).code.length > 0, "Feed has no code");
        feed = priceFeed;
    }

    /// @notice Decimals of the prices
    function decimals() external view returns (uint8) {
        return feed.decimals();
    }

    function observationCount() external view returns (uint256) {
        return observations.length;
    }

    /// @notice Record the price that the feed gives now
    function updatePrice() external {
        (, int256 answer, , uint256 updatedAt, ) = feed.latestRoundData();
        require(answer > 0 && uint256(answer) <= type(uint128).max, "Invalid price");
        require(updatedAt != 0 && updatedAt <= block.timestamp, "Incomplete round");
        require(block.timestamp - updatedAt <= WINDOW_SIZE, "Price is stale");
        uint256 price = uint256(answer);
//[cumulative
        uint256 cumulative = 0;
//cumulative]
        if (observations.length > 0) {
            Observation storage last = observations[observations.length - 1];
            require(block.timestamp - last.timestamp >= UPDATE_INTERVAL, "Too early");
//[cumulative
            cumulative = last.cumulativePrice + last.price * (block.timestamp - last.timestamp);
//cumulative]
        }
//[cumulative
        observations.push(Observation(block.timestamp, price, cumulative));
//cumulative]
//[!cumulative
        observations.push(Observation(block.timestamp, price));
//!cumulative]
        emit PriceUpdated(block.timestamp, price);
    }

//[cumulative
    /// @notice Sum of price times seconds since the first observation, up to now
    /// @dev Two readings give the average between them
    function cumulativePrice() public view returns (uint256) {
        require(observations.length > 0, "Insufficient data");
        Observation storage last = observations[observations.length - 1];
        return last.cumulativePrice + last.price * (block.timestamp - last.timestamp);
    }

    /// @notice The average over the window that ends now
    function getTwap() external view returns (uint256) {
        (uint256 first, uint256 start) = _window();
        Observation storage earliest = observations[first];
        uint256 before = earliest.cumulativePrice + earliest.price * (start - earliest.timestamp);
        return (cumulativePrice() - before) / WINDOW_SIZE;
    }

//cumulative]
//[!cumulative
    /// @notice The average over the window that ends now
    function getTwap() external view returns (uint256) {
        (uint256 first, uint256 from) = _window();
        uint256 sum = 0;
        for (uint256 i = first; i < observations.length; i++) {
            uint256 until = i + 1 < observations.length ? observations[i + 1].timestamp : block.timestamp;
            sum += observations[i].price * (until - from);
            from = until;
        }
        return sum / WINDOW_SIZE;
    }

//!cumulative]
    /// @dev The last observation at or before the start of the window, and that start
    function _window() private view returns (uint256 first, uint256 start) {
        uint256 length = observations.length;
        require(length > 0 && block.timestamp >= WINDOW_SIZE, "Insufficient data");
        start = block.timestamp - WINDOW_SIZE;
        require(observations[0].timestamp <= start, "Window not covered");
        uint256 high = length;
        while (high - first > 1) {
            uint256 middle = (first + high) / 2;
            if (observations[middle].timestamp <= start) {
                first = middle;
            } else {
                high = middle;
            }
        }
        require(length - first >= MIN_OBSERVATIONS, "Too few observations");
    }
}
