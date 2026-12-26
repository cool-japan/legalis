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

/// @dev Reads a price feed and refuses a price that is not positive or too old. The contract
/// trusts the feed. On a rollup, add a check of the feed that reports outages of the sequencer.
abstract contract PriceFeedReader {
    AggregatorV3Interface public immutable priceFeed;
    /// @notice Age in seconds from which a price is refused
    uint256 public immutable maxPriceAge;
    uint256 private immutable _priceScale;

    constructor(address feed, uint256 maxAge) {
        require(feed.code.length > 0, "Price feed required");
        require(maxAge > 0, "Invalid price age");
        uint8 feedDecimals = AggregatorV3Interface(feed).decimals();
        require(feedDecimals <= 18, "Unsupported decimals");
        priceFeed = AggregatorV3Interface(feed);
        maxPriceAge = maxAge;
        _priceScale = 10 ** (18 - feedDecimals);
    }

    /// @notice The price with 18 decimals
    function latestPrice() public view returns (uint256) {
        (, int256 answer, , uint256 updatedAt, ) = priceFeed.latestRoundData();
        require(answer > 0 && answer <= int256(uint256(type(uint96).max)), "Invalid price");
        require(
            updatedAt <= block.timestamp && block.timestamp - updatedAt <= maxPriceAge,
            "Stale price"
        );
        uint256 price = uint256(answer) * _priceScale;
        require(price <= type(uint96).max, "Invalid price");
        return price;
    }
}

