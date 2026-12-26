/// @dev Prices and amounts of concentrated liquidity (Uniswap v3 whitepaper, sections 6.1 and
/// 6.2): the price of token0 in token1 at tick i is 1.0001^i, kept as its square root with 96
/// binary digits after the point.
library ConcentratedLiquidity {
    /// @notice Beyond this tick the square root of the price no longer fits 160 bits
    int24 internal constant MAX_TICK = 887272;
    uint256 internal constant ONE_96 = 1 << 96;
    uint256 internal constant ONE_128 = 1 << 128;

    /// @dev Entry i is 1.0001^(-2^i / 2) with 128 binary digits, for i from 0 to 19
    bytes private constant FACTORS =
        hex"fffcb933bd6fad37aa2d162d1a594001fff97272373d413259a46990580e213a"
        hex"fff2e50f5f656932ef12357cf3c7fdccffe5caca7e10e4e61c3624eaa0941cd0"
        hex"ffcb9843d60f6159c9db58835c926644ff973b41fa98c081472e6896dfb254c0"
        hex"ff2ea16466c96a3843ec78b326b52861fe5dee046a99a2a811c461f1969c3053"
        hex"fcbe86c7900a88aedcffc83b479aa3a4f987a7253ac413176f2b074cf7815e54"
        hex"f3392b0822b70005940c7a398e4b70f3e7159475a2c29b7443b29c7fa6e889d9"
        hex"d097f3bdfd2022b8845ad8f792aa5825a9f746462d870fdf8a65dc1f90e061e5"
        hex"70d869a156d2a1b890bb3df62baf32f731be135f97d08fd981231505542fcfa6"
        hex"09aa508b5b7a84e1c677de54f3e99bc9005d6af8dedb81196699c329225ee604"
        hex"00002216e584f5fa1ea926041bedfe9800000000048a170391f7dc42444e8fa2";

    /// @dev The square root of the price at a tick, rounded up
    function sqrtPriceAtTick(int24 tick) internal pure returns (uint160) {
        require(tick >= -MAX_TICK && tick <= MAX_TICK, "Invalid tick");
        uint256 steps = uint256(int256(tick < 0 ? -tick : tick));
        bytes memory factors = FACTORS;
        uint256 ratio = ONE_128;
        for (uint256 i = 20; i > 0; i--) {
            if ((steps >> (i - 1)) & 1 == 1) ratio = _times(ratio, factors, i - 1);
        }
        return _price(ratio, tick > 0);
    }

    /// @dev The highest tick whose price is not above the given one. It adds the same factors in
    /// the same order as sqrtPriceAtTick, so the two agree at every tick.
    function tickAtSqrtPrice(uint160 sqrtPrice) internal pure returns (int24) {
        bool positive = sqrtPrice >= ONE_96;
        bytes memory factors = FACTORS;
        uint256 ratio = ONE_128;
        uint256 steps;
        for (uint256 i = 20; i > 0; i--) {
            uint256 more = steps + (1 << (i - 1));
            if (more > uint256(int256(MAX_TICK))) continue;
            uint256 next = _times(ratio, factors, i - 1);
            uint160 price = _price(next, positive);
            if (positive ? price <= sqrtPrice : price > sqrtPrice) {
                (steps, ratio) = (more, next);
            }
        }
        return positive ? int24(int256(steps)) : -int24(int256(steps)) - 1;
    }

    function _times(uint256 ratio, bytes memory factors, uint256 i)
        private
        pure
        returns (uint256)
    {
        uint256 factor;
        assembly ("memory-safe") {
            factor := shr(128, mload(add(add(factors, 32), mul(i, 16))))
        }
        return (ratio * factor) >> 128;
    }

    function _price(uint256 ratio, bool inverse) private pure returns (uint160) {
        if (inverse) ratio = type(uint256).max / ratio;
        return SafeCast.toUint160((ratio + type(uint32).max) >> 32);
    }

    /// @dev Amount of token0 between two prices: L / sqrt(low) - L / sqrt(high)
    function amount0(uint160 low, uint160 high, uint128 liquidity, bool roundUp)
        internal
        pure
        returns (uint256)
    {
        uint256 scaled = uint256(liquidity) << 96;
        if (roundUp) {
            return Math.ceilDiv(Math.mulDiv(scaled, high - low, high, Math.Rounding.Ceil), low);
        }
        return Math.mulDiv(scaled, high - low, high) / low;
    }

    /// @dev Amount of token1 between two prices: L * (sqrt(high) - sqrt(low))
    function amount1(uint160 low, uint160 high, uint128 liquidity, bool roundUp)
        internal
        pure
        returns (uint256)
    {
        return Math.mulDiv(
            liquidity,
            high - low,
            ONE_96,
            roundUp ? Math.Rounding.Ceil : Math.Rounding.Floor
        );
    }

    /// @dev The price after an input that stays in the range, rounded against the trader
    function priceAfter(uint160 sqrtPrice, uint128 liquidity, uint256 amount, bool zeroForOne)
        internal
        pure
        returns (uint160)
    {
        if (!zeroForOne) {
            return SafeCast.toUint160(sqrtPrice + Math.mulDiv(amount, ONE_96, liquidity));
        }
        uint256 scaled = uint256(liquidity) << 96;
        (bool fits, uint256 product) = Math.tryMul(amount, sqrtPrice);
        if (fits) {
            uint256 divisor;
            (fits, divisor) = Math.tryAdd(scaled, product);
            if (fits) {
                return SafeCast.toUint160(
                    Math.mulDiv(scaled, sqrtPrice, divisor, Math.Rounding.Ceil)
                );
            }
        }
        return SafeCast.toUint160(Math.ceilDiv(scaled, scaled / sqrtPrice + amount));
    }
}

/// @title __NAME__ Concentrated Liquidity AMM
/// @notice A pool of two tokens whose providers choose the price range of their liquidity
/// @dev Trusts nobody after deployment. Tokens whose balances change by themselves must not be
/// used; those that take a fee on transfers are refused.
contract __NAME__ConcentratedAMM is ExactTransfers {
    using SafeERC20 for IERC20;

    struct Position {
        uint128 liquidity;
        uint256 feeGrowthInside0;
        uint256 feeGrowthInside1;
        /// Withdrawn liquidity and fees that can be collected
        uint256 owed0;
        uint256 owed1;
    }

    struct TickInfo {
        /// Liquidity of all positions that begin or end here
        uint128 liquidityGross;
        /// Change of the active liquidity when the price rises above the tick
        int128 liquidityNet;
        /// Fees per liquidity earned on the other side of the tick
        uint256 feeGrowthOutside0;
        uint256 feeGrowthOutside1;
    }

    struct Swap {
        uint256 remaining;
        uint256 received;
        uint160 sqrtPrice;
        int24 tick;
        uint128 liquidity;
        uint256 feeGrowth;
    }

    uint256 private constant FEE_UNIT = 1e6;

    IERC20 public immutable token0;
    IERC20 public immutable token1;
    /// @notice Fee in millionths of the input
    uint256 public immutable fee;
    /// @notice Positions begin and end at multiples of this
    int24 public immutable tickSpacing;
    uint128 public immutable maxLiquidityPerTick;

    /// @notice Square root of the price of token0 in token1, times 2^96
    uint160 public sqrtPriceX96;
    int24 public currentTick;
    /// @notice Liquidity of the positions that contain the current price
    uint128 public liquidity;
    /// @notice Fees per unit of liquidity so far, times 2^128; they may wrap around
    uint256 public feeGrowthGlobal0;
    uint256 public feeGrowthGlobal1;

    mapping(int24 => TickInfo) public ticks;
    /// @dev One bit per usable tick at which a position begins or ends
    mapping(int256 => uint256) private _tickBits;
    /// @notice By provider, lower tick and upper tick
    mapping(address => mapping(int24 => mapping(int24 => Position))) public positions;

    event LiquidityAdded(address indexed provider, uint128 amount, int24 tickLower, int24 tickUpper);
    event LiquidityRemoved(address indexed provider, uint128 amount, int24 tickLower, int24 tickUpper);
    event Collected(address indexed provider, address indexed recipient, uint256 amount0, uint256 amount1);
    event Swapped(address indexed trader, bool zeroForOne, uint256 amountIn, uint256 amountOut, uint160 sqrtPriceX96, int24 tick);

    constructor(
        IERC20 firstToken,
        IERC20 secondToken,
        uint256 feeMillionths,
        int24 spacing,
        uint160 initialSqrtPriceX96
    ) {
        require(address(firstToken).code.length > 0, "Token required");
        require(address(firstToken) < address(secondToken), "Tokens not in order");
        require(feeMillionths <= 100000, "Fee too high");
        require(spacing > 0 && spacing <= 16384, "Invalid spacing");
        int24 maxTick = ConcentratedLiquidity.MAX_TICK;
        require(
            initialSqrtPriceX96 >= ConcentratedLiquidity.sqrtPriceAtTick(-maxTick)
                && initialSqrtPriceX96 < ConcentratedLiquidity.sqrtPriceAtTick(maxTick),
            "Invalid price"
        );
        token0 = firstToken;
        token1 = secondToken;
        fee = feeMillionths;
        tickSpacing = spacing;
        uint256 usable = uint256(int256(maxTick / spacing)) * 2 + 1;
        maxLiquidityPerTick = uint128(type(uint128).max / usable);
        sqrtPriceX96 = initialSqrtPriceX96;
        currentTick = ConcentratedLiquidity.tickAtSqrtPrice(initialSqrtPriceX96);
    }

    // Liquidity

    /// @notice Tokens that an amount of liquidity in a range consists of at the current price
    function getAmountsForLiquidity(
        uint128 amount,
        int24 tickLower,
        int24 tickUpper,
        bool roundUp
    ) public view returns (uint256 amount0, uint256 amount1) {
        uint160 low = ConcentratedLiquidity.sqrtPriceAtTick(tickLower);
        uint160 high = ConcentratedLiquidity.sqrtPriceAtTick(tickUpper);
        uint160 price = uint160(Math.min(Math.max(sqrtPriceX96, low), high));
        amount0 = ConcentratedLiquidity.amount0(price, high, amount, roundUp);
        amount1 = ConcentratedLiquidity.amount1(low, price, amount, roundUp);
    }

    /// @notice Add liquidity to specific price range
    /// @param amount liquidity, not an amount of tokens: see getAmountsForLiquidity
    function addLiquidity(
        uint128 amount,
        int24 tickLower,
        int24 tickUpper,
        uint256 maxAmount0,
        uint256 maxAmount1,
        uint256 deadline
    ) external nonReentrant returns (uint256 amount0, uint256 amount1) {
        require(block.timestamp <= deadline, "Too late");
        require(amount > 0, "Invalid amount");
        require(tickLower < tickUpper, "Invalid tick range");
        require(tickLower % tickSpacing == 0 && tickUpper % tickSpacing == 0, "Invalid tick");
        (amount0, amount1) = getAmountsForLiquidity(amount, tickLower, tickUpper, true);
        require(amount0 <= maxAmount0 && amount1 <= maxAmount1, "Price moved");
        _changeLiquidity(tickLower, tickUpper, amount, true);
        emit LiquidityAdded(msg.sender, amount, tickLower, tickUpper);
        _pull(token0, amount0);
        _pull(token1, amount1);
    }

    /// @notice Take liquidity out of a position; collect pays its tokens and the fees
    function removeLiquidity(
        uint128 amount,
        int24 tickLower,
        int24 tickUpper,
        uint256 minAmount0,
        uint256 minAmount1
    ) external nonReentrant returns (uint256 amount0, uint256 amount1) {
        Position storage position = positions[msg.sender][tickLower][tickUpper];
        require(amount > 0 && position.liquidity >= amount, "Insufficient liquidity");
        (amount0, amount1) = getAmountsForLiquidity(amount, tickLower, tickUpper, false);
        require(amount0 >= minAmount0 && amount1 >= minAmount1, "Price moved");
        _changeLiquidity(tickLower, tickUpper, amount, false);
        position.owed0 += amount0;
        position.owed1 += amount1;
        emit LiquidityRemoved(msg.sender, amount, tickLower, tickUpper);
    }

    /// @notice Pay out removed liquidity and the fees earned so far
    function collect(int24 tickLower, int24 tickUpper, address recipient)
        external
        nonReentrant
        returns (uint256 amount0, uint256 amount1)
    {
        require(recipient != address(0), "Invalid recipient");
        Position storage position = positions[msg.sender][tickLower][tickUpper];
        if (position.liquidity > 0) _creditFees(position, tickLower, tickUpper);
        (amount0, amount1) = (position.owed0, position.owed1);
        (position.owed0, position.owed1) = (0, 0);
        emit Collected(msg.sender, recipient, amount0, amount1);
        if (amount0 > 0) token0.safeTransfer(recipient, amount0);
        if (amount1 > 0) token1.safeTransfer(recipient, amount1);
    }

    // Trading

    /// @notice Sell a token for the other one
    /// @param zeroForOne whether token0 is sold
    /// @param sqrtPriceLimitX96 the trade stops at this price; zero for no limit
    /// @return amountIn what was sold, less than offered if the limit was reached
    function swap(
        bool zeroForOne,
        uint256 amountOffered,
        uint256 minAmountOut,
        uint160 sqrtPriceLimitX96,
        address recipient,
        uint256 deadline
    ) external nonReentrant returns (uint256 amountIn, uint256 amountOut) {
        require(block.timestamp <= deadline, "Too late");
        require(recipient != address(0), "Invalid recipient");
        require(amountOffered > 0 && amountOffered <= type(uint128).max, "Invalid amount");
        uint160 limit = _priceLimit(zeroForOne, sqrtPriceLimitX96);
        Swap memory state = Swap(
            amountOffered,
            0,
            sqrtPriceX96,
            currentTick,
            liquidity,
            zeroForOne ? feeGrowthGlobal0 : feeGrowthGlobal1
        );
        while (state.remaining > 0 && state.sqrtPrice != limit) _step(state, zeroForOne, limit);
        (sqrtPriceX96, currentTick, liquidity) = (state.sqrtPrice, state.tick, state.liquidity);
        if (zeroForOne) feeGrowthGlobal0 = state.feeGrowth;
        else feeGrowthGlobal1 = state.feeGrowth;
        (amountIn, amountOut) = (amountOffered - state.remaining, state.received);
        require(amountOut > 0 && amountOut >= minAmountOut, "Too little received");
        emit Swapped(msg.sender, zeroForOne, amountIn, amountOut, state.sqrtPrice, state.tick);
        _pull(zeroForOne ? token0 : token1, amountIn);
        (zeroForOne ? token1 : token0).safeTransfer(recipient, amountOut);
    }

    function _priceLimit(bool zeroForOne, uint160 limit) private view returns (uint160) {
        uint160 lowest = ConcentratedLiquidity.sqrtPriceAtTick(-ConcentratedLiquidity.MAX_TICK);
        uint160 highest = ConcentratedLiquidity.sqrtPriceAtTick(ConcentratedLiquidity.MAX_TICK);
        if (limit == 0) return zeroForOne ? lowest : highest - 1;
        require(limit >= lowest && limit < highest, "Invalid price limit");
        require(zeroForOne ? limit < sqrtPriceX96 : limit > sqrtPriceX96, "Price limit reached");
        return limit;
    }

    /// @dev Trades up to the next tick at which the liquidity can change
    function _step(Swap memory state, bool zeroForOne, uint160 limit) private {
        (int24 next, bool used) = _nextTick(state.tick, zeroForOne);
        uint160 boundary = ConcentratedLiquidity.sqrtPriceAtTick(next);
        uint160 target = zeroForOne
            ? uint160(Math.max(boundary, limit))
            : uint160(Math.min(boundary, limit));
        uint160 start = state.sqrtPrice;
        _fill(state, target, zeroForOne);
        if (state.sqrtPrice == boundary) {
            if (used) _cross(state, next, zeroForOne);
            state.tick = zeroForOne ? next - 1 : next;
        } else if (state.sqrtPrice != start) {
            state.tick = ConcentratedLiquidity.tickAtSqrtPrice(state.sqrtPrice);
        }
    }

    /// @dev Trades within a range of constant liquidity
    function _fill(Swap memory state, uint160 target, bool zeroForOne) private view {
        if (state.liquidity == 0) {
            state.sqrtPrice = target;
            return;
        }
        uint160 start = state.sqrtPrice;
        uint256 available = Math.mulDiv(state.remaining, FEE_UNIT - fee, FEE_UNIT);
        uint256 needed = _input(start, target, state.liquidity, zeroForOne);
        uint256 charged;
        if (available >= needed) {
            state.sqrtPrice = target;
            charged = Math.mulDiv(needed, fee, FEE_UNIT - fee, Math.Rounding.Ceil);
            state.remaining -= needed + charged;
        } else {
            state.sqrtPrice =
                ConcentratedLiquidity.priceAfter(start, state.liquidity, available, zeroForOne);
            needed = _input(start, state.sqrtPrice, state.liquidity, zeroForOne);
            charged = state.remaining - needed;
            state.remaining = 0;
        }
        state.received += zeroForOne
            ? ConcentratedLiquidity.amount1(state.sqrtPrice, start, state.liquidity, false)
            : ConcentratedLiquidity.amount0(start, state.sqrtPrice, state.liquidity, false);
        unchecked {
            state.feeGrowth +=
                Math.mulDiv(charged, ConcentratedLiquidity.ONE_128, state.liquidity);
        }
    }

    /// @dev What has to be paid to move the price, without the fee
    function _input(uint160 from, uint160 to, uint128 active, bool zeroForOne)
        private
        pure
        returns (uint256)
    {
        return zeroForOne
            ? ConcentratedLiquidity.amount0(to, from, active, true)
            : ConcentratedLiquidity.amount1(from, to, active, true);
    }

    function _cross(Swap memory state, int24 tick, bool zeroForOne) private {
        TickInfo storage info = ticks[tick];
        unchecked {
            info.feeGrowthOutside0 =
                (zeroForOne ? state.feeGrowth : feeGrowthGlobal0) - info.feeGrowthOutside0;
            info.feeGrowthOutside1 =
                (zeroForOne ? feeGrowthGlobal1 : state.feeGrowth) - info.feeGrowthOutside1;
        }
        int256 change = zeroForOne ? -int256(info.liquidityNet) : int256(info.liquidityNet);
        state.liquidity = SafeCast.toUint128(uint256(int256(uint256(state.liquidity)) + change));
    }

    // Positions and ticks

    function _changeLiquidity(int24 lower, int24 upper, uint128 amount, bool add) private {
        _changeTick(lower, amount, add, true);
        _changeTick(upper, amount, add, false);
        Position storage position = positions[msg.sender][lower][upper];
        _creditFees(position, lower, upper);
        position.liquidity = add ? position.liquidity + amount : position.liquidity - amount;
        if (ticks[lower].liquidityGross == 0) _clearTick(lower);
        if (ticks[upper].liquidityGross == 0) _clearTick(upper);
        if (currentTick >= lower && currentTick < upper) {
            liquidity = add ? liquidity + amount : liquidity - amount;
        }
    }

    function _changeTick(int24 tick, uint128 amount, bool add, bool lower) private {
        TickInfo storage info = ticks[tick];
        if (info.liquidityGross == 0) {
            // By convention all fees so far were earned below the tick.
            if (tick <= currentTick) {
                info.feeGrowthOutside0 = feeGrowthGlobal0;
                info.feeGrowthOutside1 = feeGrowthGlobal1;
            }
            _flip(tick);
        }
        info.liquidityGross = add ? info.liquidityGross + amount : info.liquidityGross - amount;
        require(info.liquidityGross <= maxLiquidityPerTick, "Too much liquidity");
        int128 change = SafeCast.toInt128(int256(uint256(amount)));
        info.liquidityNet += add == lower ? change : -change;
    }

    function _clearTick(int24 tick) private {
        delete ticks[tick];
        _flip(tick);
    }

    /// @dev Adds the fees since the last change to what a position is owed
    function _creditFees(Position storage position, int24 lower, int24 upper) private {
        (uint256 inside0, uint256 inside1) = _feeGrowthInside(lower, upper);
        unchecked {
            position.owed0 += Math.mulDiv(
                inside0 - position.feeGrowthInside0, position.liquidity, ConcentratedLiquidity.ONE_128
            );
            position.owed1 += Math.mulDiv(
                inside1 - position.feeGrowthInside1, position.liquidity, ConcentratedLiquidity.ONE_128
            );
        }
        (position.feeGrowthInside0, position.feeGrowthInside1) = (inside0, inside1);
    }

    /// @dev Fees per liquidity earned in a range: all, less those below and those above
    function _feeGrowthInside(int24 lower, int24 upper)
        private
        view
        returns (uint256 inside0, uint256 inside1)
    {
        TickInfo storage low = ticks[lower];
        TickInfo storage high = ticks[upper];
        unchecked {
            if (currentTick < lower) {
                inside0 = low.feeGrowthOutside0 - high.feeGrowthOutside0;
                inside1 = low.feeGrowthOutside1 - high.feeGrowthOutside1;
            } else if (currentTick >= upper) {
                inside0 = high.feeGrowthOutside0 - low.feeGrowthOutside0;
                inside1 = high.feeGrowthOutside1 - low.feeGrowthOutside1;
            } else {
                inside0 = feeGrowthGlobal0 - low.feeGrowthOutside0 - high.feeGrowthOutside0;
                inside1 = feeGrowthGlobal1 - low.feeGrowthOutside1 - high.feeGrowthOutside1;
            }
        }
    }

    function _flip(int24 tick) private {
        int256 index = int256(tick) / tickSpacing;
        _tickBits[index >> 8] ^= 1 << uint256(index & 255);
    }

    /// @dev The next used tick below (or at) the current one, or above it. If the word of 256
    /// ticks has none, the last tick of the word is returned.
    function _nextTick(int24 tick, bool down) private view returns (int24 next, bool used) {
        int256 index = int256(tick) / tickSpacing;
        if (tick < 0 && tick % tickSpacing != 0) index--;
        if (!down) index++;
        int256 word = index >> 8;
        uint256 bit = uint256(index & 255);
        uint256 bits = _tickBits[word];
        uint256 position;
        if (down) {
            bits &= type(uint256).max >> (255 - bit);
            position = bits == 0 ? 0 : Math.log2(bits);
        } else {
            bits &= type(uint256).max << bit;
            // The lowest bit alone
            unchecked {
                position = bits == 0 ? 255 : Math.log2(bits & (0 - bits));
            }
        }
        used = bits != 0;
        int256 found = (word * 256 + int256(position)) * tickSpacing;
        int256 maxTick = ConcentratedLiquidity.MAX_TICK;
        if (found > maxTick) found = maxTick;
        if (found < -maxTick) found = -maxTick;
        next = int24(found);
    }
}
