/// @dev The price of European options by Black and Scholes (1973), in fixed-point numbers with
/// 96 binary digits after the point. Logarithm, exponential and normal distribution are summed
/// as series until a term vanishes, so that prices are off by a few units in the 18th digit of
/// the larger one of spot and strike.
library BlackScholes {
    uint256 private constant ONE = 1 << 96;
    uint256 private constant LN_2 = 54916777467707473351141471128;
    uint256 private constant SQRT_2_PI = 198595552305314927273837084509;

    /// @param strike with 18 decimals, like all numbers here
    /// @param timeToExpiry in seconds
    /// @param volatility per year, 1e18 is 100%
    /// @param rate risk-free interest per year, compounded continuously
    function price(
        uint256 strike,
        uint256 spot,
        uint256 timeToExpiry,
        uint256 volatility,
        uint256 rate,
        bool isCall
    ) internal pure returns (uint256) {
        require(strike > 0 && strike <= type(uint96).max, "Invalid strike");
        require(spot > 0 && spot <= type(uint96).max, "Invalid spot");
        require(timeToExpiry <= 3650 days, "Expiry too late");
        require(volatility <= 10e18, "Invalid volatility");
        require(rate <= 1e18, "Invalid rate");
        uint256 time = (timeToExpiry * ONE) / 365 days;
        uint256 discounted = Math.mulDiv(strike, ONE, exp(Math.mulDiv(rate, time, 1e18)));
        require(discounted > 0, "Invalid strike");
        uint256 deviation = Math.mulDiv(volatility, Math.sqrt(time * ONE), 1e18);
        uint256 spotPart;
        uint256 strikePart;
        if (deviation == 0) {
            // Without uncertainty the option is worth what it is known to pay.
            bool pays = isCall ? spot > discounted : discounted > spot;
            (spotPart, strikePart) = pays ? (spot, discounted) : (uint256(0), uint256(0));
        } else {
            // ln(spot / discounted strike), so that the interest is already in it
            int256 distance = ln(Math.mulDiv(spot, ONE, discounted));
            int256 d1 = distance * int256(ONE) / int256(deviation) + int256(deviation / 2);
            int256 d2 = d1 - int256(deviation);
            if (!isCall) (d1, d2) = (-d1, -d2);
            spotPart = Math.mulDiv(spot, normal(d1), ONE);
            strikePart = Math.mulDiv(discounted, normal(d2), ONE);
        }
        (uint256 plus, uint256 minus) =
            isCall ? (spotPart, strikePart) : (strikePart, spotPart);
        return plus > minus ? plus - minus : 0;
    }

    /// @dev e^x = 2^k * e^r with r < ln 2, and the Taylor series of e^r
    function exp(uint256 x) internal pure returns (uint256 sum) {
        uint256 k = x / LN_2;
        uint256 r = x % LN_2;
        uint256 term = ONE;
        for (uint256 n = 1; term > 0; n++) {
            sum += term;
            term = (term * r) / (n * ONE);
        }
        return sum << k;
    }

    /// @dev ln(m * 2^k) = k ln 2 + 2 artanh((m - 1) / (m + 1)) with 1 <= m < 2
    function ln(uint256 x) internal pure returns (int256) {
        require(x > 0, "Logarithm of zero");
        uint256 top = Math.log2(x);
        uint256 m = top >= 96 ? x >> (top - 96) : x << (96 - top);
        uint256 z = ((m - ONE) * ONE) / (m + ONE);
        uint256 square = (z * z) / ONE;
        uint256 sum;
        for (uint256 n = 1; z > 0; n += 2) {
            sum += z / n;
            z = (z * square) / ONE;
        }
        return (int256(top) - 96) * int256(LN_2) + int256(2 * sum);
    }

    /// @dev Distribution function of the standard normal distribution: 1/2 plus the density
    /// times x + x^3/3 + x^5/(3*5) + ... (Abramowitz and Stegun 26.2.11). Beyond 9 it differs
    /// from 0 or 1 by less than 2e-19.
    function normal(int256 x) internal pure returns (uint256) {
        uint256 a = x >= 0 ? uint256(x) : uint256(-x);
        if (a >= 9 * ONE) return x >= 0 ? ONE : 0;
        uint256 square = (a * a) / ONE;
        uint256 term = a;
        uint256 sum;
        for (uint256 n = 3; term > 0; n += 2) {
            sum += term;
            term = (term * square) / (n * ONE);
        }
        uint256 part = Math.mulDiv(Math.mulDiv(sum, ONE, exp(square / 2)), ONE, SQRT_2_PI);
        part = Math.min(part, ONE / 2);
        return x >= 0 ? ONE / 2 + part : ONE / 2 - part;
    }
}

