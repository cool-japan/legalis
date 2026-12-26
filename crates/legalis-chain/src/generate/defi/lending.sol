/// @title __NAME__ Lending Protocol
/// @notice Lenders supply an ERC-20 token; borrowers take it out against ETH
/// @dev Trusts the price feed for the price of 1 ETH in the token lent. A debt that no collateral
/// covers any more is borne by the lenders.
contract __NAME__Lending is ExactTransfers, PriceFeedReader {
    using SafeERC20 for IERC20;

    /// @notice Debt may reach 75% of the collateral's value
    uint256 public constant COLLATERAL_FACTOR = 75e16;
    /// @notice Above 80% it can be liquidated, half of it at a time
    uint256 public constant LIQUIDATION_THRESHOLD = 80e16;
    /// @notice Above 85% it can be liquidated as a whole
    uint256 public constant FULL_LIQUIDATION = 85e16;
    /// @notice A liquidator receives collateral worth 105% of what is repaid
    uint256 public constant LIQUIDATION_BONUS = 105e16;

    /// @notice Yearly rate at which the interest reaches the kink of 80% utilization: 5%
    uint256 public constant RATE_AT_KINK = 5e16;
    /// @notice Yearly rate when everything is lent: 100%
    uint256 public constant RATE_AT_FULL = 1e18;
    uint256 public constant KINK = 80e16;

    uint256 private constant RAY = 1e27;
    uint256 private constant VIRTUAL_SHARES = 1e6;

    IERC20 public immutable asset;
    uint256 private immutable _unit;

    /// @notice ETH of each borrower, in wei
    mapping(address => uint256) public deposits;
    /// @notice Shares of each lender
    mapping(address => uint256) public shares;
    uint256 public totalShares;
    /// @notice Tokens that are not lent
    uint256 public cash;

    /// @notice What a debt of 1 has grown to, with 27 decimals
    uint256 public borrowIndex = RAY;
    uint256 public lastAccrual;
    /// @dev Debts divided by the index
    mapping(address => uint256) private _scaledDebt;
    uint256 private _totalScaledDebt;

    event Supplied(address indexed lender, uint256 amount, uint256 shares);
    event Redeemed(address indexed lender, uint256 amount, uint256 shares);
    event Deposited(address indexed user, uint256 amount);
    event Withdrawn(address indexed user, uint256 amount);
    event Borrowed(address indexed user, uint256 amount);
    event Repaid(address indexed user, address indexed payer, uint256 amount);
    event Liquidated(address indexed user, address indexed liquidator, uint256 repaid, uint256 seized);
    event BadDebt(address indexed user, uint256 amount);

    constructor(address token, address feed, uint256 maxAge) PriceFeedReader(feed, maxAge) {
        uint8 tokenDecimals = IERC20Metadata(token).decimals();
        require(tokenDecimals <= 18, "Unsupported decimals");
        asset = IERC20(token);
        _unit = 10 ** tokenDecimals;
        lastAccrual = block.timestamp;
    }

    // Lenders

    /// @notice What the lenders own: tokens here and debts with interest
    function totalAssets() public view returns (uint256) {
        return cash + Math.mulDiv(_totalScaledDebt, currentIndex(), RAY);
    }

    /// @notice Lend tokens
    function supply(uint256 amount, uint256 minShares)
        external
        nonReentrant
        returns (uint256 minted)
    {
        accrueInterest();
        minted = Math.mulDiv(amount, totalShares + VIRTUAL_SHARES, totalAssets() + 1);
        require(minted > 0 && minted >= minShares, "Too few shares");
        cash += amount;
        totalShares += minted;
        shares[msg.sender] += minted;
        emit Supplied(msg.sender, amount, minted);
        _pull(asset, amount);
    }

    /// @notice Take lent tokens back, as far as they are not lent on
    function redeem(uint256 burned, uint256 minAmount)
        external
        nonReentrant
        returns (uint256 amount)
    {
        accrueInterest();
        require(shares[msg.sender] >= burned, "Insufficient shares");
        amount = Math.mulDiv(burned, totalAssets() + 1, totalShares + VIRTUAL_SHARES);
        require(amount >= minAmount, "Too little");
        require(amount <= cash, "Not enough cash");
        cash -= amount;
        totalShares -= burned;
        shares[msg.sender] -= burned;
        emit Redeemed(msg.sender, amount, burned);
        asset.safeTransfer(msg.sender, amount);
    }

    // Borrowers

    /// @notice Deposit collateral
    function deposit() external payable {
        deposits[msg.sender] += msg.value;
        emit Deposited(msg.sender, msg.value);
    }

    /// @notice Withdraw collateral that the debt does not need
    function withdraw(uint256 amount) external nonReentrant {
        accrueInterest();
        require(deposits[msg.sender] >= amount, "Insufficient deposit");
        deposits[msg.sender] -= amount;
        if (_scaledDebt[msg.sender] > 0) _requireCollateral(msg.sender);
        emit Withdrawn(msg.sender, amount);
        _sendEther(msg.sender, amount);
    }

    /// @notice Borrow against collateral
    function borrow(uint256 amount) external nonReentrant {
        accrueInterest();
        require(amount > 0, "Invalid amount");
        require(amount <= cash, "Not enough cash");
        uint256 scaled = Math.mulDiv(amount, RAY, borrowIndex, Math.Rounding.Ceil);
        _scaledDebt[msg.sender] += scaled;
        _totalScaledDebt += scaled;
        cash -= amount;
        _requireCollateral(msg.sender);
        emit Borrowed(msg.sender, amount);
        asset.safeTransfer(msg.sender, amount);
    }

    /// @notice Repay a debt, one's own or another's; more than the debt is not taken
    function repay(address user, uint256 amount) external nonReentrant returns (uint256 repaid) {
        accrueInterest();
        repaid = Math.min(amount, borrows(user));
        require(repaid > 0, "Nothing to repay");
        _reduceDebt(user, repaid);
        emit Repaid(user, msg.sender, repaid);
        _pull(asset, repaid);
    }

    /// @notice Repay a debt that lacks collateral and receive collateral at a discount
    /// @param minSeized least amount of ETH to receive
    function liquidate(address user, uint256 amount, uint256 minSeized)
        external
        nonReentrant
        returns (uint256 repaid, uint256 seized)
    {
        accrueInterest();
        uint256 price = latestPrice();
        uint256 debt = borrows(user);
        uint256 value = _value(deposits[user], price);
        require(debt > Math.mulDiv(value, LIQUIDATION_THRESHOLD, 1e18), "Healthy");
        bool whole = debt > Math.mulDiv(value, FULL_LIQUIDATION, 1e18);
        repaid = Math.min(amount, whole ? debt : Math.ceilDiv(debt, 2));
        seized = Math.mulDiv(repaid, LIQUIDATION_BONUS, _unit);
        seized = Math.mulDiv(seized, 1e18, price);
        if (seized >= deposits[user]) {
            // The collateral does not cover the bonus: repay in proportion to what is left.
            seized = deposits[user];
            repaid = Math.min(repaid, Math.mulDiv(value, 1e18, LIQUIDATION_BONUS, Math.Rounding.Ceil));
        }
        require(seized >= minSeized, "Too little collateral");
        deposits[user] -= seized;
        if (repaid > 0) _reduceDebt(user, repaid);
        emit Liquidated(user, msg.sender, repaid, seized);
        if (deposits[user] == 0 && _scaledDebt[user] > 0) {
            emit BadDebt(user, borrows(user));
            _totalScaledDebt -= _scaledDebt[user];
            _scaledDebt[user] = 0;
        }
        if (repaid > 0) _pull(asset, repaid);
        _sendEther(msg.sender, seized);
    }

    /// @notice The debt of a borrower with interest up to now
    function borrows(address user) public view returns (uint256) {
        return Math.mulDiv(_scaledDebt[user], currentIndex(), RAY, Math.Rounding.Ceil);
    }

    // Interest

    /// @notice The yearly interest rate now, with 18 decimals
    function interestRate() public view returns (uint256) {
        uint256 lent = Math.mulDiv(_totalScaledDebt, borrowIndex, RAY);
        if (lent == 0) return 0;
        uint256 used = Math.mulDiv(lent, 1e18, lent + cash);
        if (used <= KINK) return RATE_AT_KINK * used / KINK;
        return RATE_AT_KINK + (RATE_AT_FULL - RATE_AT_KINK) * (used - KINK) / (1e18 - KINK);
    }

    /// @notice The index with the interest since the last transaction
    function currentIndex() public view returns (uint256) {
        uint256 elapsed = block.timestamp - lastAccrual;
        if (elapsed == 0) return borrowIndex;
        return borrowIndex + Math.mulDiv(borrowIndex, interestRate() * elapsed, 365 days * 1e18);
    }

    /// @notice Add the interest since the last transaction to all debts
    function accrueInterest() public {
        borrowIndex = currentIndex();
        lastAccrual = block.timestamp;
    }

    /// @dev Value of an amount of ETH in units of the token
    function _value(uint256 amount, uint256 price) private view returns (uint256) {
        return Math.mulDiv(amount, price * _unit, 1e36);
    }

    function _requireCollateral(address user) private view {
        uint256 value = _value(deposits[user], latestPrice());
        require(
            borrows(user) <= Math.mulDiv(value, COLLATERAL_FACTOR, 1e18),
            "Insufficient collateral"
        );
    }

    function _reduceDebt(address user, uint256 amount) private {
        uint256 scaled = amount >= borrows(user)
            ? _scaledDebt[user]
            : Math.mulDiv(amount, RAY, borrowIndex);
        _scaledDebt[user] -= scaled;
        _totalScaledDebt -= scaled;
        cash += amount;
    }

    function _sendEther(address to, uint256 amount) private {
        (bool success, ) = to.call{value: amount}("");
        require(success, "Transfer failed");
    }
}
