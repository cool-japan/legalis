/// @title __NAME__
/// @notice Shared library for common operations
/// @dev Deploy once and link to multiple contracts: its functions are not copied into the code of
/// the contracts that use them, but called with `delegatecall` at the address of the library
library __NAME__ {
    /// @notice Validates an address is not zero
    function validateAddress(address addr) external pure {
        require(addr != address(0), "Invalid address");
    }

    /// @notice A share of a value, rounded down
    /// @param percent In units of 1 / precision percent, at most 100 * precision
    function percentage(uint256 value, uint256 percent, uint256 precision)
        public
        pure
        returns (uint256)
    {
        require(precision > 0, "Invalid precision");
        require(percent <= 100 * precision, "Percent too high");
        return Math.mulDiv(value, percent, 100 * precision);
    }

    /// @notice Checks if a value is within bounds
    function inRange(uint256 value, uint256 min, uint256 max) external pure returns (bool) {
        return value >= min && value <= max;
    }

    /// @notice An element of an array, with a reason when there is none
    function safeGet(uint256[] storage arr, uint256 index) external view returns (uint256) {
        require(index < arr.length, "Index out of bounds");
        return arr[index];
    }

    /// @notice Calculates compound interest, rounded down in every period
    /// @param rate In units of 1/10000 percent per period
    function compound(uint256 principal, uint256 rate, uint256 periods)
        external
        pure
        returns (uint256)
    {
        uint256 result = principal;
        for (uint256 i = 0; i < periods; i++) {
            result = result + percentage(result, rate, 10000);
        }
        return result;
    }
}
