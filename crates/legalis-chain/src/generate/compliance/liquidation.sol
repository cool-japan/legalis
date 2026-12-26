import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

__PARTS__/// @title LiquidationProtection
/// @notice Loans against collateral whose liquidations are kept from setting each other off
/// @dev The owner lends one ERC-20 token against another, without interest. Prices are debt
/// tokens per whole collateral token with 18 decimals. Trusts: the owner, both tokens and the
/// price feed. The share of all collateral that a sale puts on the market stands for its
/// price impact: the contract sees no market.
contract LiquidationProtection is Ownable, Pausable, PriceFeedReader, ExactTransfers {
    using SafeERC20 for IERC20;

    struct Position {
        uint256 collateral;
        uint256 debt;
    }

    struct LiquidationLimits {
        uint256 lastBlockNumber;
        uint256 liquidatedThisBlock;
        uint256 totalLiquidated;
        /// All collateral at the start of the block
        uint256 collateralAtStart;
    }

    bool public constant circuitBreakerEnabled = __BREAKER__;
    /// @notice Most collateral that is liquidated in a block, in percent of all
    uint256 public constant maxLiquidationPerBlock = __PER_BLOCK__;
    /// @notice Most collateral that is sold at once, in percent of all
    uint256 public constant priceImpactThreshold = __IMPACT__;
    bool public constant emergencyPauseEnabled = __PAUSE__;
    bool public constant gradualLiquidationEnabled = __GRADUAL__;

    /// @notice What a liquidator pays at once, in basis points of the price of the feed
    uint256 public constant LIQUIDATION_PRICE = 9500;
//[gradual
    /// @notice An auction starts at this price, in basis points of that of the feed
    uint256 public constant AUCTION_START = 10500;
    /// @notice and falls to this one
    uint256 public constant AUCTION_FLOOR = 8000;
    /// @notice within these seconds
    uint256 public constant AUCTION_DURATION = 1 hours;
    /// @notice An auction without a buyer ends after these seconds and has to be started again
    uint256 public constant AUCTION_LIFETIME = 4 hours;
//gradual]
//[pause
    /// @notice Seconds after which anybody can end a pause
    uint256 public constant MAX_PAUSE = 1 days;
//pause]

    IERC20 public immutable collateralToken;
    IERC20 public immutable debtToken;
    /// @notice Percent of its debt that a position has to be worth to be safe from liquidation
    uint256 public immutable liquidationRatio;
    /// @notice Percent of the debt that borrowing and withdrawing have to leave
    uint256 public immutable borrowRatio;
    uint256 private immutable _collateralUnit;
    uint256 private immutable _debtUnit;

    mapping(address => Position) public positions;
    LiquidationLimits public limits;
    uint256 public totalCollateral;
    uint256 public totalDebt;
    /// @notice Debt tokens that can be borrowed
    uint256 public available;
    /// @notice Debt that no collateral was left for: the loss of the owner
    uint256 public badDebt;
    uint256 public circuitBreakerTrips;
//[pause
    uint256 public pausedAt;
//pause]
//[gradual

    /// @notice A gradual liquidation: tranches that are auctioned one after the other
    struct Auction {
        uint256 startedAt;
        /// Collateral that is left of the tranche
        uint256 tranche;
    }

    mapping(address => Auction) public auctions;

    event GradualLiquidationStarted(address indexed position, uint256 totalAmount);
    event TrancheStarted(address indexed position, uint256 collateral);
    event GradualLiquidationEnded(address indexed position);
//gradual]

    event Funded(uint256 amount);
    event FundsWithdrawn(uint256 amount);
    event CollateralAdded(address indexed position, uint256 amount);
    event CollateralWithdrawn(address indexed position, uint256 amount);
    event Borrowed(address indexed position, uint256 amount);
    event Repaid(address indexed position, address indexed payer, uint256 amount);
    event LiquidationExecuted(
        address indexed position,
        address indexed liquidator,
        uint256 collateral,
        uint256 payment
    );
    event BadDebt(address indexed position, uint256 amount);
    event CircuitBreakerTriggered(uint256 liquidated, uint256 threshold);

    /// @param liquidationRatioPercent Below this ratio of collateral to debt a position is sold
    /// @param borrowRatioPercent The ratio that borrowing has to leave, and a liquidation restores
    constructor(
        IERC20Metadata collateral,
        IERC20Metadata debt,
        address feed,
        uint256 maxAge,
        uint256 liquidationRatioPercent,
        uint256 borrowRatioPercent
    ) Ownable(msg.sender) PriceFeedReader(feed, maxAge) {
        require(collateral != debt, "Two tokens required");
        require(collateral.decimals() <= 18 && debt.decimals() <= 18, "Unsupported decimals");
        require(liquidationRatioPercent >= 110, "Liquidation ratio below 110");
        require(borrowRatioPercent > liquidationRatioPercent, "Borrow ratio too low");
        require(borrowRatioPercent <= 1000, "Borrow ratio above 1000");
        collateralToken = collateral;
        debtToken = debt;
        _collateralUnit = 10 ** collateral.decimals();
        _debtUnit = 10 ** debt.decimals();
        liquidationRatio = liquidationRatioPercent;
        borrowRatio = borrowRatioPercent;
    }

    /// @notice Adds debt tokens that can be borrowed
    function fund(uint256 amount) external onlyOwner nonReentrant {
        _pull(debtToken, amount);
        available += amount;
        emit Funded(amount);
    }

    function withdrawFunds(uint256 amount) external onlyOwner nonReentrant {
        require(amount <= available, "Not available");
        available -= amount;
        debtToken.safeTransfer(msg.sender, amount);
        emit FundsWithdrawn(amount);
    }

    /// @notice Adds collateral to one's position, also during a pause
    function addCollateral(uint256 amount) external nonReentrant {
        require(amount > 0, "Invalid amount");
        _openBlock();
        _pull(collateralToken, amount);
        positions[msg.sender].collateral += amount;
        totalCollateral += amount;
        emit CollateralAdded(msg.sender, amount);
//[gradual
        _endIfHealthy(msg.sender);
//gradual]
    }

    function withdrawCollateral(uint256 amount) external nonReentrant whenNotPaused {
        Position storage position = positions[msg.sender];
        require(amount > 0 && amount <= position.collateral, "Invalid amount");
        _openBlock();
        position.collateral -= amount;
        totalCollateral -= amount;
        require(_covers(position, borrowRatio), "Not enough collateral");
        collateralToken.safeTransfer(msg.sender, amount);
        emit CollateralWithdrawn(msg.sender, amount);
    }

    function borrow(uint256 amount) external nonReentrant whenNotPaused {
        require(amount > 0 && amount <= available, "Invalid amount");
        Position storage position = positions[msg.sender];
        position.debt += amount;
        totalDebt += amount;
        available -= amount;
        require(_covers(position, borrowRatio), "Not enough collateral");
        debtToken.safeTransfer(msg.sender, amount);
        emit Borrowed(msg.sender, amount);
    }

    /// @notice Pays back debt of a position, also during a pause
    function repay(address account, uint256 amount) external nonReentrant {
        Position storage position = positions[account];
        require(amount > 0 && amount <= position.debt, "Invalid amount");
        _pull(debtToken, amount);
        position.debt -= amount;
        totalDebt -= amount;
        available += amount;
        emit Repaid(account, msg.sender, amount);
//[gradual
        _endIfHealthy(account);
//gradual]
    }

    /// @notice Whether a position is worth enough to be safe from liquidation
    function isHealthy(address account) public view returns (bool) {
        return _covers(positions[account], liquidationRatio);
    }

    /// @notice Buys collateral of a position that is not healthy, at LIQUIDATION_PRICE. The
    /// payment reduces its debt.
    /// @dev Takes no more than brings the position back to `borrowRatio`, and no more than the
    /// block may still have.
//[gradual
    /// A sale above `priceImpactThreshold` starts a gradual liquidation instead.
//gradual]
    /// @param amount Most collateral to take
    /// @param maxPrice Highest price to pay, in debt tokens per collateral token, 18 decimals
    /// @return sold Collateral that the caller got
    function liquidate(address account, uint256 amount, uint256 maxPrice)
        external
        nonReentrant
        whenNotPaused
        returns (uint256 sold)
    {
        require(amount > 0, "Invalid amount");
//[gradual
        require(!_isOnSale(account), "In gradual liquidation");
//gradual]
        _openBlock();
        uint256 marketPrice = latestPrice();
        require(!_coversAt(positions[account], liquidationRatio, marketPrice), "Position is healthy");
        uint256 price = (marketPrice * LIQUIDATION_PRICE) / 10000;
        uint256 wanted = Math.min(amount, _sellable(positions[account], marketPrice, price));
        if (calculatePriceImpact(limits.liquidatedThisBlock + wanted) > priceImpactThreshold) {
//[gradual
            _startTranche(account);
            emit GradualLiquidationStarted(account, wanted);
            return 0;
//gradual]
//[!gradual
            revert("Price impact too high");
//!gradual]
        }
        return _sell(account, wanted, price, maxPrice);
    }

    /// @notice Share of the collateral at the start of the block that a sale is, in percent,
    /// rounded up
    function calculatePriceImpact(uint256 amount) public view returns (uint256) {
        uint256 all = _collateralAtStart();
        return all == 0 ? 0 : Math.mulDiv(amount, 100, all, Math.Rounding.Ceil);
    }
//[gradual

    /// @notice Starts a gradual liquidation of a position that is not healthy, or starts it
    /// again when nobody has bought for AUCTION_LIFETIME
    function startGradualLiquidation(address account) external nonReentrant whenNotPaused {
        require(!_isOnSale(account), "In gradual liquidation");
        _openBlock();
        uint256 marketPrice = latestPrice();
        require(!_coversAt(positions[account], liquidationRatio, marketPrice), "Position is healthy");
        uint256 price = (marketPrice * AUCTION_START) / 10000;
        emit GradualLiquidationStarted(account, _sellable(positions[account], marketPrice, price));
        _startTranche(account);
    }

    /// @notice Buys from the tranche on sale, at the price of the auction. When the tranche is
    /// sold and the position is still not healthy, the next one starts.
    /// @param amount Most collateral to take
    /// @param maxPrice Highest price to pay, in debt tokens per collateral token, 18 decimals
    /// @return sold Collateral that the caller got
    function buy(address account, uint256 amount, uint256 maxPrice)
        external
        nonReentrant
        whenNotPaused
        returns (uint256 sold)
    {
        require(amount > 0, "Invalid amount");
        require(_isOnSale(account), "Not on sale");
        _openBlock();
        uint256 marketPrice = latestPrice();
        require(!_coversAt(positions[account], liquidationRatio, marketPrice), "Position is healthy");
        uint256 price = _auctionPrice(auctions[account].startedAt, marketPrice);
        uint256 wanted = Math.min(
            Math.min(amount, auctions[account].tranche),
            _sellable(positions[account], marketPrice, price)
        );
        sold = _sell(account, wanted, price, maxPrice);
        auctions[account].tranche -= sold;
        if (_covers(positions[account], liquidationRatio)) {
            _end(account);
        } else if (auctions[account].tranche == 0) {
            _startTranche(account);
        }
    }

    /// @notice The present price of the auction for a position
    function auctionPrice(address account) external view returns (uint256) {
        require(_isOnSale(account), "Not on sale");
        return _auctionPrice(auctions[account].startedAt, latestPrice());
    }

    /// @notice Ends the liquidation of a position that is healthy again
    function endGradualLiquidation(address account) external {
        require(auctions[account].startedAt != 0, "Not on sale");
        require(isHealthy(account), "Position is not healthy");
        _end(account);
    }
//gradual]

    /// @notice Sets the counter of the block back, and ends a pause
    function resetCircuitBreaker() external onlyOwner {
        limits.liquidatedThisBlock = 0;
        if (paused()) {
            _unpause();
        }
    }
//[pause

    /// @notice Ends a pause that has lasted MAX_PAUSE
    function resume() external {
        require(block.timestamp >= pausedAt + MAX_PAUSE, "Pause not over");
        _unpause();
    }
//pause]

    /// @notice Get current liquidation stats
    function getLiquidationStats() external view returns (
        uint256 liquidatedThisBlock,
        uint256 totalLiquidated,
        uint256 remainingCapacity
    ) {
        return (_liquidatedNow(), limits.totalLiquidated, _capacity());
    }

    /// @dev The value of an amount of collateral in debt tokens
    function _value(uint256 collateral, uint256 price, Math.Rounding rounding)
        private
        view
        returns (uint256)
    {
        return Math.mulDiv(collateral, price * _debtUnit, _collateralUnit * 1e18, rounding);
    }

    function _covers(Position storage position, uint256 ratio) private view returns (bool) {
        return position.debt == 0 || _coversAt(position, ratio, latestPrice());
    }

    function _coversAt(Position storage position, uint256 ratio, uint256 price)
        private
        view
        returns (bool)
    {
        uint256 value = _value(position.collateral, price, Math.Rounding.Floor);
        return value * 100 >= position.debt * ratio;
    }

    /// @dev The collateral to sell at `price` until the position is back at `borrowRatio`, or,
    /// where selling cannot do that, until the debt is paid. With value V and debt D at the
    /// price of the feed, target t, and s for the price of the sale relative to it, selling
    /// the value x leaves V - x and D - s * x, so x = (t * D - V) / (t * s - 1).
    function _sellable(Position storage position, uint256 marketPrice, uint256 price)
        private
        view
        returns (uint256)
    {
        uint256 most = position.collateral;
        // Enough to pay the whole debt
        most = Math.min(
            most,
            Math.mulDiv(position.debt, _collateralUnit * 1e18, price * _debtUnit, Math.Rounding.Ceil)
        );
        if (borrowRatio * price > 100 * marketPrice) {
            uint256 value = _value(position.collateral, marketPrice, Math.Rounding.Floor);
            uint256 missing = position.debt * borrowRatio - value * 100;
            uint256 restoring = Math.mulDiv(
                missing,
                _collateralUnit * 1e18,
                (borrowRatio * price - 100 * marketPrice) * _debtUnit,
                Math.Rounding.Ceil
            );
            most = Math.min(most, restoring);
        }
        return most;
    }

    /// @dev Takes collateral out of a position against a payment that reduces its debt
    function _sell(address account, uint256 wanted, uint256 price, uint256 maxPrice)
        private
        returns (uint256 sold)
    {
        require(price <= maxPrice, "Price above maximum");
        uint256 capacity = _capacity();
        sold = Math.min(wanted, capacity);
        require(sold > 0, "Circuit breaker: liquidation limit reached");
        Position storage position = positions[account];
        uint256 payment = Math.min(_value(sold, price, Math.Rounding.Ceil), position.debt);

        position.collateral -= sold;
        position.debt -= payment;
        totalCollateral -= sold;
        totalDebt -= payment;
        available += payment;
        limits.liquidatedThisBlock += sold;
        limits.totalLiquidated += sold;
        emit LiquidationExecuted(account, msg.sender, sold, payment);
        if (position.collateral == 0 && position.debt > 0) {
            uint256 lost = position.debt;
            position.debt = 0;
            totalDebt -= lost;
            badDebt += lost;
            emit BadDebt(account, lost);
        }
        // The block has had all it may have. This sale still counts.
        if (circuitBreakerEnabled && sold == capacity) {
            circuitBreakerTrips++;
            emit CircuitBreakerTriggered(limits.liquidatedThisBlock, maxLiquidationPerBlock);
//[pause
            pausedAt = block.timestamp;
            _pause();
//pause]
        }

        _pull(debtToken, payment);
        collateralToken.safeTransfer(msg.sender, sold);
    }

    /// @dev Notes the collateral at the start of a block, before anything changes it
    function _openBlock() private {
        if (block.number > limits.lastBlockNumber) {
            limits.lastBlockNumber = block.number;
            limits.liquidatedThisBlock = 0;
            limits.collateralAtStart = totalCollateral;
        }
    }

    function _collateralAtStart() private view returns (uint256) {
        return block.number > limits.lastBlockNumber ? totalCollateral : limits.collateralAtStart;
    }

    function _liquidatedNow() private view returns (uint256) {
        return block.number > limits.lastBlockNumber ? 0 : limits.liquidatedThisBlock;
    }

    /// @dev Collateral that can still be liquidated in this block
    function _capacity() private view returns (uint256) {
        if (!circuitBreakerEnabled) return type(uint256).max;
        uint256 most =
            Math.mulDiv(_collateralAtStart(), maxLiquidationPerBlock, 100, Math.Rounding.Ceil);
        uint256 used = _liquidatedNow();
        return most > used ? most - used : 0;
    }
//[gradual

    function _isOnSale(address account) private view returns (bool) {
        uint256 startedAt = auctions[account].startedAt;
//[pause
        // The price has fallen during a pause: the sale starts anew after it
        if (startedAt <= pausedAt) return false;
//pause]
        return startedAt != 0 && block.timestamp <= startedAt + AUCTION_LIFETIME;
    }

    function _auctionPrice(uint256 startedAt, uint256 marketPrice) private view returns (uint256) {
        uint256 passed = Math.min(block.timestamp - startedAt, AUCTION_DURATION);
        uint256 fallen = ((AUCTION_START - AUCTION_FLOOR) * passed) / AUCTION_DURATION;
        return (marketPrice * (AUCTION_START - fallen)) / 10000;
    }

    /// @dev A tranche is what may be sold at once
    function _startTranche(address account) private {
        uint256 most =
            Math.mulDiv(_collateralAtStart(), priceImpactThreshold, 100, Math.Rounding.Ceil);
        uint256 tranche = Math.min(positions[account].collateral, most);
        auctions[account] = Auction(block.timestamp, tranche);
        emit TrancheStarted(account, tranche);
    }

    /// @dev Without a current price it leaves the sale, which cannot go on then either: paying
    /// back must not depend on the feed
    function _endIfHealthy(address account) private {
        if (auctions[account].startedAt == 0) return;
        Position storage position = positions[account];
        if (position.debt == 0) {
            _end(account);
            return;
        }
        try this.latestPrice() returns (uint256 price) {
            if (_coversAt(position, liquidationRatio, price)) _end(account);
        } catch {}
    }

    function _end(address account) private {
        delete auctions[account];
        emit GradualLiquidationEnded(account);
    }
//gradual]
}
