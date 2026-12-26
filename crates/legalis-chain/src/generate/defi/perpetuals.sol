/// @title __NAME__ Perpetual Futures
/// @notice Positions on the price of the feed, with collateral in an ERC-20 token. A pool of
/// deposits is the other side of every position
/// @dev Trusts the price feed, and that one token is worth one unit of the feed's currency. The
/// profit of a position is limited to its value at the start, which the pool keeps in reserve,
/// so that every profit can be paid. The pool bears losses beyond a position's collateral, and
/// the advantage of traders who know the market's price before the feed has it; the opening fee
/// is all that offsets it.
contract __NAME__Perpetuals is ExactTransfers, PriceFeedReader {
    using SafeERC20 for IERC20;

    struct Position {
        /// Units of the underlying with 18 decimals
        uint256 size;
        uint256 collateral;
        uint256 entryPrice;
        bool isLong;
        /// Largest profit, held in reserve by the pool
        uint256 reserved;
        int256 entryFunding;
    }

    uint256 public constant MAX_LEVERAGE = 10;
    /// @notice Part of a position's value that the margin has to keep: 5%
    uint256 public constant MAINTENANCE_MARGIN_BPS = 500;
    /// @notice Reward of a liquidator, from the margin left: 1% of the position's value
    uint256 public constant LIQUIDATION_REWARD_BPS = 100;
    /// @notice Fee for opening, paid to the pool: 0.1% of the position's value
    uint256 public constant OPENING_FEE_BPS = 10;
    /// @notice Funding per day when all positions are on one side: 1%
    int256 public constant MAX_DAILY_FUNDING = 1e16;
    /// @notice Time a deposit stays in the pool at least
    uint256 public constant POOL_LOCK = 1 days;

    uint256 private constant VIRTUAL_SHARES = 1e6;
    uint256 private constant MAX_OPEN_SIZE = type(uint120).max;

    IERC20 public immutable collateralToken;
    uint256 private immutable _unit;

    mapping(address => Position) public positions;

    /// @notice What traders can withdraw after others settled their positions
    mapping(address => uint256) public credits;

    /// @notice Tokens of the pool; the collateral of open positions is not part of them
    uint256 public poolBalance;
    /// @notice Part of the pool that open positions could win
    uint256 public poolReserved;
    uint256 public totalPoolShares;
    mapping(address => uint256) public poolShares;
    mapping(address => uint256) public poolLockedUntil;

    /// @notice What a long position of one unit has paid since the start, a short one received
    int256 public cumulativeFunding;
    uint256 public lastFunding;

    /// @dev Totals over the open positions of one side
    struct Side {
        uint256 size;
        /// Sum of size * entryPrice
        uint256 entryValue;
        /// Sum of size * entryFunding
        int256 entryFunding;
        /// Most that the side can win and lose
        uint256 reserved;
        uint256 collateral;
    }

    Side public longs;
    Side public shorts;

    event PoolFunded(address indexed provider, uint256 amount, uint256 shares);
    event PoolWithdrawn(address indexed provider, uint256 amount, uint256 shares);
    event PositionOpened(address indexed trader, uint256 size, bool isLong);
    event PositionClosed(address indexed trader, uint256 price, int256 profit, uint256 payout);
    event PositionLiquidated(address indexed trader, address indexed liquidator, uint256 reward);

    constructor(address token, address feed, uint256 maxAge) PriceFeedReader(feed, maxAge) {
        uint8 tokenDecimals = IERC20Metadata(token).decimals();
        require(tokenDecimals <= 18, "Unsupported decimals");
        collateralToken = IERC20(token);
        _unit = 10 ** tokenDecimals;
        lastFunding = block.timestamp;
    }

    // Pool

    /// @notice The pool's tokens less what the open positions have won so far
    /// @dev A side wins at most its reserve and loses at most its collateral. The limits of the
    /// single positions are not summed: while one of several positions of a side is beyond its
    /// own limit, and until someone settles or liquidates it, the value is approximate.
    function poolValue() public view returns (uint256) {
        uint256 price = latestPrice();
        int256 funding = _currentFunding(price);
        int256 value = int256(poolBalance) - _won(longs, true, price, funding)
            - _won(shorts, false, price, funding);
        return value > 0 ? uint256(value) : 0;
    }

    /// @dev What the positions of a side have won together, or lost if it is negative
    function _won(Side storage side, bool isLong, uint256 price, int256 funding)
        private
        view
        returns (int256)
    {
        int256 change = int256(side.size) * (int256(price) - funding)
            - int256(side.entryValue) + side.entryFunding;
        int256 won = _tokens(isLong ? change : -change);
        int256 most = int256(side.reserved);
        int256 least = -int256(side.collateral);
        return won > most ? most : (won < least ? least : won);
    }

    /// @notice Add to the pool
    function fundPool(uint256 amount, uint256 minShares)
        external
        nonReentrant
        returns (uint256 shares)
    {
        accrueFunding();
        shares = Math.mulDiv(amount, totalPoolShares + VIRTUAL_SHARES, poolValue() + 1);
        require(shares > 0 && shares >= minShares, "Too few shares");
        poolBalance += amount;
        totalPoolShares += shares;
        poolShares[msg.sender] += shares;
        poolLockedUntil[msg.sender] = block.timestamp + POOL_LOCK;
        emit PoolFunded(msg.sender, amount, shares);
        _pull(collateralToken, amount);
    }

    /// @notice Withdraw from the part of the pool that is not in reserve
    function withdrawPool(uint256 shares, uint256 minAmount)
        external
        nonReentrant
        returns (uint256 amount)
    {
        require(block.timestamp >= poolLockedUntil[msg.sender], "Locked");
        require(poolShares[msg.sender] >= shares, "Insufficient shares");
        accrueFunding();
        amount = Math.mulDiv(shares, poolValue() + 1, totalPoolShares + VIRTUAL_SHARES);
        require(amount >= minAmount, "Too little");
        require(amount <= poolBalance - poolReserved, "Pool in use");
        poolBalance -= amount;
        totalPoolShares -= shares;
        poolShares[msg.sender] -= shares;
        emit PoolWithdrawn(msg.sender, amount, shares);
        collateralToken.safeTransfer(msg.sender, amount);
    }

    // Positions

    /// @notice Open perpetual position at the price of the feed
    /// @param acceptablePrice the highest price for a long position, the lowest for a short one
    function openPosition(uint256 size, uint256 collateral, bool isLong, uint256 acceptablePrice)
        external
        nonReentrant
    {
        require(positions[msg.sender].size == 0, "Position open");
        accrueFunding();
        uint256 price = latestPrice();
        require(isLong ? price <= acceptablePrice : price >= acceptablePrice, "Price moved");
        require(size <= MAX_OPEN_SIZE, "Invalid size");
        uint256 value = _value(size, price, Math.Rounding.Ceil);
        require(value > 0, "Invalid size");
        uint256 fee = Math.mulDiv(value, OPENING_FEE_BPS, 10000, Math.Rounding.Ceil);
        require(collateral > fee, "Insufficient collateral");
        uint256 margin = collateral - fee;
        require(margin * MAX_LEVERAGE >= value, "Leverage too high");
        poolBalance += fee;
        poolReserved += value;
        require(poolReserved <= poolBalance, "Pool too small");
        positions[msg.sender] = Position(size, margin, price, isLong, value, cumulativeFunding);
        Side storage side = isLong ? longs : shorts;
        side.size += size;
        require(side.size <= MAX_OPEN_SIZE, "Too many positions");
        side.entryValue += size * price;
        side.entryFunding += int256(size) * cumulativeFunding;
        side.reserved += value;
        side.collateral += margin;
        emit PositionOpened(msg.sender, size, isLong);
        _pull(collateralToken, collateral);
    }

    /// @notice Add to the margin of a position
    function addCollateral(uint256 amount) external nonReentrant {
        require(positions[msg.sender].size > 0, "No position");
        positions[msg.sender].collateral += amount;
        (positions[msg.sender].isLong ? longs : shorts).collateral += amount;
        _pull(collateralToken, amount);
    }

    /// @notice Close one's position at the price of the feed
    /// @param acceptablePrice the lowest price for a long position, the highest for a short one
    function closePosition(uint256 acceptablePrice) external nonReentrant returns (uint256 payout) {
        accrueFunding();
        uint256 price = latestPrice();
        bool isLong = positions[msg.sender].isLong;
        require(isLong ? price >= acceptablePrice : price <= acceptablePrice, "Price moved");
        payout = _close(msg.sender, price);
        if (payout > 0) collateralToken.safeTransfer(msg.sender, payout);
    }

    /// @notice Close a position whose margin no longer suffices, for a reward
    function liquidate(address trader) external nonReentrant returns (uint256 reward) {
        accrueFunding();
        uint256 price = latestPrice();
        require(isLiquidatable(trader), "Margin suffices");
        uint256 value = _value(positions[trader].size, price, Math.Rounding.Floor);
        uint256 left = _close(trader, price);
        reward = Math.min(left, Math.mulDiv(value, LIQUIDATION_REWARD_BPS, 10000));
        emit PositionLiquidated(trader, msg.sender, reward);
        if (reward > 0) collateralToken.safeTransfer(msg.sender, reward);
        credits[trader] += left - reward;
    }

    /// @notice Pay out a position that has reached its largest profit, which frees the reserve
    function settleAtLimit(address trader) external nonReentrant returns (uint256 payout) {
        accrueFunding();
        uint256 price = latestPrice();
        require(positions[trader].size > 0, "No position");
        require(profitAt(trader, price) >= int256(positions[trader].reserved), "Below the limit");
        payout = _close(trader, price);
        credits[trader] += payout;
    }

    /// @notice Withdraw what others' settlement of one's position left
    function withdrawCredit() external nonReentrant returns (uint256 amount) {
        amount = credits[msg.sender];
        require(amount > 0, "Nothing to withdraw");
        credits[msg.sender] = 0;
        collateralToken.safeTransfer(msg.sender, amount);
    }

    /// @notice Profit of a position at a price, after funding, before it is limited
    function profitAt(address trader, uint256 price) public view returns (int256) {
        Position storage position = positions[trader];
        int256 funding = _currentFunding(price) - position.entryFunding;
        int256 size = int256(position.size);
        int256 change = int256(price) - int256(position.entryPrice) - funding;
        return _tokens(position.isLong ? size * change : -size * change);
    }

    /// @notice Whether margin and profit are below the maintenance margin
    function isLiquidatable(address trader) public view returns (bool) {
        Position storage position = positions[trader];
        if (position.size == 0) return false;
        uint256 price = latestPrice();
        uint256 value = _value(position.size, price, Math.Rounding.Ceil);
        int256 margin = int256(position.collateral) + profitAt(trader, price);
        return margin < int256(Math.mulDiv(value, MAINTENANCE_MARGIN_BPS, 10000));
    }

    // Funding

    /// @notice Part of the price that long positions pay to short ones per day, with 18 decimals.
    /// It is negative when the short side is larger
    function fundingRate() public view returns (int256) {
        int256 long_ = int256(longs.size);
        int256 short_ = int256(shorts.size);
        if (long_ + short_ == 0) return 0;
        return MAX_DAILY_FUNDING * (long_ - short_) / (long_ + short_);
    }

    /// @notice Record the funding since the last transaction
    function accrueFunding() public {
        cumulativeFunding = _currentFunding(latestPrice());
        lastFunding = block.timestamp;
    }

    function _currentFunding(uint256 price) private view returns (int256) {
        int256 elapsed = int256(block.timestamp - lastFunding);
        return cumulativeFunding + int256(price) * fundingRate() * elapsed / (1 days * 1e18);
    }

    /// @dev Removes a position and moves its result between trader and pool
    function _close(address trader, uint256 price) private returns (uint256 payout) {
        Position memory position = positions[trader];
        require(position.size > 0, "No position");
        int256 profit = profitAt(trader, price);
        if (profit >= 0) {
            uint256 gain = Math.min(uint256(profit), position.reserved);
            poolBalance -= gain;
            payout = position.collateral + gain;
        } else {
            uint256 loss = Math.min(uint256(-profit), position.collateral);
            poolBalance += loss;
            payout = position.collateral - loss;
        }
        poolReserved -= position.reserved;
        Side storage side = position.isLong ? longs : shorts;
        side.size -= position.size;
        side.entryValue -= position.size * position.entryPrice;
        side.entryFunding -= int256(position.size) * position.entryFunding;
        side.reserved -= position.reserved;
        side.collateral -= position.collateral;
        delete positions[trader];
        emit PositionClosed(trader, price, profit, payout);
    }

    function _value(uint256 size, uint256 price, Math.Rounding rounding)
        private
        view
        returns (uint256)
    {
        return Math.mulDiv(size, price * _unit, 1e36, rounding);
    }

    /// @dev From a product of two numbers with 18 decimals to tokens, rounded down
    function _tokens(int256 amount) private view returns (int256) {
        if (amount >= 0) return int256(Math.mulDiv(uint256(amount), _unit, 1e36));
        return -int256(Math.mulDiv(uint256(-amount), _unit, 1e36, Math.Rounding.Ceil));
    }
}
