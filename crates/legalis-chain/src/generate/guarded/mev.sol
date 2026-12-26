import "@openzeppelin/contracts/access/Ownable2Step.sol";
import "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
import "@openzeppelin/contracts/utils/math/Math.sol";

/// @dev The part of the router of Uniswap V2 that is used
interface IUniswapV2Router {
    function getAmountsOut(uint256 amountIn, address[] calldata path)
        external
        view
        returns (uint256[] memory amounts);

    function swapExactTokensForTokens(
        uint256 amountIn,
        uint256 amountOutMin,
        address[] calldata path,
        address to,
        uint256 deadline
    ) external returns (uint256[] memory amounts);
}

//[feeds
/// @dev The interface of a Chainlink price feed
interface IPriceFeed {
    function decimals() external view returns (uint8);

    function latestRoundData()
        external
        view
        returns (uint80 roundId, int256 answer, uint256 startedAt, uint256 updatedAt, uint80 answeredInRound);
}

//feeds]
/// @title __NAME__
/// @notice Swaps tokens on an exchange with bounds that other transactions cannot move
//[feeds
/// @dev Trusts: the router, the price feeds, and the owner, who names the feeds.
//feeds]
//[!feeds
/// @dev Trusts: the router. The bound is taken from the quote of the exchange itself, which a
/// transaction right before this one can move: only `minAmountOut` protects the trader then.
//!feeds]
contract __NAME__ is Ownable2Step, ReentrancyGuard {
    using SafeERC20 for IERC20;

    struct Order {
        address tokenIn;
        address tokenOut;
        uint256 amountIn;
        uint256 minAmountOut;
        uint256 deadline;
    }

    /// @notice How far below the fair amount `minAmountOut` may be, in 1/10000
    uint256 public constant MAX_SLIPPAGE_BPS = __SLIPPAGE__;
    IUniswapV2Router public immutable router;
//[feeds
    /// @notice Age in seconds from which a price is refused
    uint256 public immutable maxPriceAge;
    /// @notice The price of each token, all in the same currency
    mapping(address token => IPriceFeed) public feedOf;
//feeds]
//[sandwich
    mapping(address => uint256) public lastTradeBlock;
//sandwich]
//[commit

    struct Commitment {
        bytes32 commitment;
        uint256 blockNumber;
    }

    /// @notice Blocks between a commitment and its order
    uint256 public constant MIN_BLOCK_DELAY = __DELAY__;
    mapping(address => Commitment) public commitments;

    event CommitmentMade(address indexed user, bytes32 commitment, uint256 blockNumber);
    event CommitmentRevealed(address indexed user, bytes32 commitment);
//commit]

    event TradeExecuted(
        address indexed user,
        address indexed tokenIn,
        address indexed tokenOut,
        uint256 amountIn,
        uint256 amountOut,
        uint256 fairAmountOut
    );
//[feeds
    event FeedSet(address indexed token, address feed);
//feeds]

    constructor(IUniswapV2Router exchange__AGE__) Ownable(msg.sender) {
        require(address(exchange).code.length > 0, "Router has no code");
        router = exchange;
//[feeds
        require(priceAge > 0, "Invalid price age");
        maxPriceAge = priceAge;
//feeds]
    }

//[feeds
    /// @notice Name the price feed of a token; zero ends its support
    function setFeed(address token, IPriceFeed feed) external onlyOwner {
        require(address(feed) == address(0) || feed.decimals() <= 18, "Unsupported decimals");
        feedOf[token] = feed;
        emit FeedSet(token, address(feed));
    }

//feeds]
//[commit
    /// @notice Announce an order without showing it. A new commitment replaces the old one.
    /// @param commitment The result of `commitmentOf`; compute it off the chain
    function commit(bytes32 commitment) external {
        require(commitment != bytes32(0), "Empty commitment");
        commitments[msg.sender] = Commitment(commitment, block.number);
        emit CommitmentMade(msg.sender, commitment, block.number);
    }

    /// @notice What the trader commits to
    /// @dev Calling it over a public node shows the order to that node. The salt has to be random.
    function commitmentOf(address trader, Order calldata order, bytes32 salt) public view returns (bytes32) {
        return keccak256(abi.encode(block.chainid, address(this), trader, order, salt));
    }

    /// @notice Carry out the order that was committed to
    function reveal(Order calldata order, bytes32 salt) external nonReentrant returns (uint256 amountOut) {
        Commitment memory made = commitments[msg.sender];
        require(made.commitment != bytes32(0), "No commitment found");
        require(block.number >= made.blockNumber + MIN_BLOCK_DELAY, "Block delay not met");
        require(made.commitment == commitmentOf(msg.sender, order, salt), "Invalid reveal");
        delete commitments[msg.sender];
        emit CommitmentRevealed(msg.sender, made.commitment);
        return _executeSwap(order);
    }

//commit]
//[!commit
    /// @notice Swap `amountIn` of a token, which the caller has approved, for another
    function swap(Order calldata order) external nonReentrant returns (uint256 amountOut) {
        return _executeSwap(order);
    }

//!commit]
    /// @notice What the order is worth in the other token
//[fair
    /// by the price feeds
//fair]
//[!fair
    /// by the quote of the exchange
//!fair]
    function fairAmountOut(address tokenIn, address tokenOut, uint256 amountIn) public view returns (uint256) {
//[fair
        return _feedAmount(tokenIn, tokenOut, amountIn);
//fair]
//[!fair
        return _quote(tokenIn, tokenOut, amountIn);
//!fair]
    }

    function _executeSwap(Order calldata order) private returns (uint256 amountOut) {
        require(block.timestamp <= order.deadline, "Deadline expired");
        require(order.amountIn > 0 && order.minAmountOut > 0, "Invalid amount");
        require(order.tokenIn != order.tokenOut, "Same token");
//[sandwich
        require(lastTradeBlock[msg.sender] != block.number, "Same-block trade prevented");
        lastTradeBlock[msg.sender] = block.number;
        // The first half of a sandwich moves the price of the exchange away from the market
        uint256 market = _feedAmount(order.tokenIn, order.tokenOut, order.amountIn);
        require(
            _quote(order.tokenIn, order.tokenOut, order.amountIn) >= _least(market),
            "Exchange price off the market"
        );
//sandwich]
        uint256 fair = fairAmountOut(order.tokenIn, order.tokenOut, order.amountIn);
        require(order.minAmountOut >= _least(fair), "Slippage too high");

        IERC20 tokenIn = IERC20(order.tokenIn);
        uint256 held = tokenIn.balanceOf(address(this));
        tokenIn.safeTransferFrom(msg.sender, address(this), order.amountIn);
        require(tokenIn.balanceOf(address(this)) == held + order.amountIn, "The token kept a part");
        amountOut = IERC20(order.tokenOut).balanceOf(msg.sender);
        tokenIn.forceApprove(address(router), order.amountIn);
        router.swapExactTokensForTokens(
            order.amountIn, order.minAmountOut, _path(order.tokenIn, order.tokenOut), msg.sender, order.deadline
        );
        tokenIn.forceApprove(address(router), 0);
        require(tokenIn.balanceOf(address(this)) == held, "The router did not take the amount");
        // What arrived counts, not what the router says
        amountOut = IERC20(order.tokenOut).balanceOf(msg.sender) - amountOut;
        require(amountOut >= order.minAmountOut, "Insufficient output");
        emit TradeExecuted(msg.sender, order.tokenIn, order.tokenOut, order.amountIn, amountOut, fair);
    }

    /// @dev The least of `amount` that the slippage leaves, rounded up
    function _least(uint256 amount) private pure returns (uint256) {
        return Math.mulDiv(amount, 10000 - MAX_SLIPPAGE_BPS, 10000, Math.Rounding.Ceil);
    }

    function _path(address tokenIn, address tokenOut) private pure returns (address[] memory path) {
        path = new address[](2);
        path[0] = tokenIn;
        path[1] = tokenOut;
    }

//[quote
    function _quote(address tokenIn, address tokenOut, uint256 amountIn) private view returns (uint256) {
        return router.getAmountsOut(amountIn, _path(tokenIn, tokenOut))[1];
    }

//quote]
//[feeds
    function _feedAmount(address tokenIn, address tokenOut, uint256 amountIn) private view returns (uint256) {
        uint256 worth = Math.mulDiv(amountIn, _price(tokenIn), 10 ** IERC20Metadata(tokenIn).decimals());
        return Math.mulDiv(worth, 10 ** IERC20Metadata(tokenOut).decimals(), _price(tokenOut));
    }

    /// @dev The price of one token with 18 decimals
    function _price(address token) private view returns (uint256) {
        IPriceFeed feed = feedOf[token];
        require(address(feed) != address(0), "No price feed");
        (, int256 answer, , uint256 updatedAt, ) = feed.latestRoundData();
        require(answer > 0 && uint256(answer) <= type(uint128).max, "Invalid price");
        require(
            updatedAt <= block.timestamp && block.timestamp - updatedAt <= maxPriceAge,
            "Stale price"
        );
        return uint256(answer) * 10 ** (18 - feed.decimals());
    }
//feeds]
}
