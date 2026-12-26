/// @title __NAME__ Options Contract
/// @notice European options with full cover: the writer deposits what the option can cost, the
/// buyer pays the Black-Scholes price at the spot price of the feed
/// @dev Trusts the price feed for the premium only: an exercised option is settled by delivery.
/// The writer chooses the volatility. The feed gives the price of one underlying token in the
/// quote token.
contract __NAME__Options is ExactTransfers, PriceFeedReader {
    using SafeERC20 for IERC20;

    struct Option {
        uint256 strike;
        uint256 expiry;
        bool isCall;
        /// Units of the underlying; zero once the option is settled
        uint256 amount;
        uint256 volatility;
        address writer;
        address holder;
        /// What the contract keeps: underlying for a call, quote token for a put
        uint256 cover;
    }

    /// @notice How long after its expiry an option can be exercised
    uint256 public constant EXERCISE_WINDOW = 1 days;

    IERC20 public immutable underlying;
    IERC20 public immutable quote;
    /// @notice Risk-free interest per year with 18 decimals
    uint256 public immutable riskFreeRate;
    uint256 private immutable _underlyingUnit;
    uint256 private immutable _quoteUnit;

    mapping(uint256 => Option) public options;
    uint256 public optionCount;
    /// @notice Premiums and strike payments, by receiver, in the quote token
    mapping(address => uint256) public credits;
    /// @notice Underlying tokens that holders of puts delivered, by writer
    mapping(address => uint256) public deliveries;

    event OptionWritten(uint256 indexed id, address indexed writer, bool isCall, uint256 strike, uint256 expiry, uint256 amount);
    event OptionBought(uint256 indexed id, address indexed holder, uint256 premium);
    event OptionExercised(uint256 indexed id);
    event CoverReclaimed(uint256 indexed id);

    constructor(
        address underlyingToken,
        address quoteToken,
        address feed,
        uint256 maxAge,
        uint256 rate
    ) PriceFeedReader(feed, maxAge) {
        require(underlyingToken != quoteToken, "Same token");
        uint8 underlyingDecimals = IERC20Metadata(underlyingToken).decimals();
        uint8 quoteDecimals = IERC20Metadata(quoteToken).decimals();
        require(underlyingDecimals <= 18 && quoteDecimals <= 18, "Unsupported decimals");
        require(rate <= 1e18, "Invalid rate");
        underlying = IERC20(underlyingToken);
        quote = IERC20(quoteToken);
        riskFreeRate = rate;
        _underlyingUnit = 10 ** underlyingDecimals;
        _quoteUnit = 10 ** quoteDecimals;
    }

    /// @notice Black-Scholes price of an option on one underlying token, with 18 decimals
    /// @param timeToExpiry in seconds
    /// @param volatility per year, 1e18 is 100%
    /// @param rate risk-free interest per year, compounded continuously
    function calculatePrice(
        uint256 strike,
        uint256 spot,
        uint256 timeToExpiry,
        uint256 volatility,
        uint256 rate,
        bool isCall
    ) public pure returns (uint256) {
        return BlackScholes.price(strike, spot, timeToExpiry, volatility, rate, isCall);
    }

    /// @notice Offer an option and deposit its cover
    function writeOption(
        bool isCall,
        uint256 strike,
        uint256 expiry,
        uint256 amount,
        uint256 volatility
    ) external nonReentrant returns (uint256 id) {
        require(expiry > block.timestamp && expiry <= block.timestamp + 3650 days, "Invalid expiry");
        require(strike > 0 && strike <= type(uint96).max, "Invalid strike");
        require(amount > 0 && amount <= type(uint128).max, "Invalid amount");
        require(volatility > 0 && volatility <= 10e18, "Invalid volatility");
        uint256 cover = isCall ? amount : _quoteAmount(amount, strike);
        id = optionCount++;
        options[id] =
            Option(strike, expiry, isCall, amount, volatility, msg.sender, address(0), cover);
        emit OptionWritten(id, msg.sender, isCall, strike, expiry, amount);
        _pull(isCall ? underlying : quote, cover);
    }

    /// @notice What the option costs now, in the quote token
    function premium(uint256 id) public view returns (uint256) {
        Option storage option = options[id];
        require(option.amount > 0, "No option");
        require(block.timestamp < option.expiry, "Expired");
        uint256 price = calculatePrice(
            option.strike,
            latestPrice(),
            option.expiry - block.timestamp,
            option.volatility,
            riskFreeRate,
            option.isCall
        );
        return _quoteAmount(option.amount, price);
    }

    /// @notice Buy an option that is on offer
    function buyOption(uint256 id, uint256 maxPremium) external nonReentrant {
        Option storage option = options[id];
        uint256 cost = premium(id);
        require(option.holder == address(0), "Already sold");
        require(cost > 0, "Worthless");
        require(cost <= maxPremium, "Premium too high");
        option.holder = msg.sender;
        credits[option.writer] += cost;
        emit OptionBought(id, msg.sender, cost);
        _pull(quote, cost);
    }

    /// @notice Exercise an option in the day after its expiry: pay the strike and receive the
    /// underlying, or for a put the other way round
    function exercise(uint256 id) external nonReentrant {
        Option memory option = options[id];
        require(option.amount > 0 && option.holder == msg.sender, "Not the holder");
        require(block.timestamp >= option.expiry, "Not expired");
        require(block.timestamp < option.expiry + EXERCISE_WINDOW, "Too late");
        options[id].amount = 0;
        emit OptionExercised(id);
        if (option.isCall) {
            uint256 cost = _quoteAmount(option.amount, option.strike);
            credits[option.writer] += cost;
            _pull(quote, cost);
            underlying.safeTransfer(msg.sender, option.cover);
        } else {
            deliveries[option.writer] += option.amount;
            _pull(underlying, option.amount);
            quote.safeTransfer(msg.sender, option.cover);
        }
    }

    /// @notice Take the cover back while the option is unsold, or after it was not exercised
    function reclaim(uint256 id) external nonReentrant {
        Option memory option = options[id];
        require(option.amount > 0 && option.writer == msg.sender, "Not the writer");
        require(
            option.holder == address(0) || block.timestamp >= option.expiry + EXERCISE_WINDOW,
            "Option in force"
        );
        options[id].amount = 0;
        emit CoverReclaimed(id);
        (option.isCall ? underlying : quote).safeTransfer(msg.sender, option.cover);
    }

    /// @notice Withdraw premiums, strike payments and deliveries
    function withdrawProceeds() external nonReentrant {
        uint256 paid = credits[msg.sender];
        uint256 delivered = deliveries[msg.sender];
        require(paid > 0 || delivered > 0, "Nothing to withdraw");
        credits[msg.sender] = 0;
        deliveries[msg.sender] = 0;
        if (paid > 0) quote.safeTransfer(msg.sender, paid);
        if (delivered > 0) underlying.safeTransfer(msg.sender, delivered);
    }

    /// @dev Value of an amount of the underlying in the quote token, rounded up
    function _quoteAmount(uint256 amount, uint256 price) private view returns (uint256) {
        return Math.mulDiv(
            amount, price * _quoteUnit, _underlyingUnit * 1e18, Math.Rounding.Ceil
        );
    }
}
