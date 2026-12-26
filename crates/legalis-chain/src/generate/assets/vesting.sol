import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
//[revocable
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
//revocable]

/// @title __NAME__
/// @notice Releases tokens to a beneficiary over time: nothing before the cliff, then in
/// proportion to the time since the start
/// @dev Send the tokens to this contract. What comes in later is treated as if it had been there
/// from the start.
//[revocable
contract __NAME__ is Ownable {
//revocable]
//[!revocable
contract __NAME__ {
//!revocable]
    using SafeERC20 for IERC20;

//[named
    address public constant beneficiary = __BENEFICIARY__;
//named]
//[!named
    address public immutable beneficiary;
//!named]
//[dated
    uint256 public constant start = __START__;
//dated]
//[!dated
    /// @notice The time of the deployment
    uint256 public immutable start;
//!dated]
    uint256 public constant cliffDuration = __CLIFF__;
    uint256 public constant duration = __DURATION__;
    bool public constant revocable = __REVOCABLE__;

    mapping(address => uint256) public released;
//[revocable
    mapping(address => bool) public revoked;
//revocable]

    event TokensReleased(address indexed token, uint256 amount);
//[revocable
    event VestingRevoked(address indexed token, uint256 refund);
//revocable]

__CONSTRUCTOR__
    /// @notice Sends the beneficiary what has vested. Anybody can call this
    function release(address token) external {
        uint256 amount = releasableAmount(token);
        require(amount > 0, "No tokens to release");
        released[token] += amount;
        IERC20(token).safeTransfer(beneficiary, amount);
        emit TokensReleased(token, amount);
    }
//[revocable

    /// @notice Ends the vesting of a token: the owner gets what has not vested. What has vested
    /// stays here for the beneficiary
    function revoke(address token) external onlyOwner {
        require(!revoked[token], "Already revoked");
        uint256 refund = IERC20(token).balanceOf(address(this)) - releasableAmount(token);
        revoked[token] = true;
        IERC20(token).safeTransfer(owner(), refund);
        emit VestingRevoked(token, refund);
    }
//revocable]

    /// @notice What has vested so far, released tokens included
    function vestedAmount(address token) public view returns (uint256) {
        uint256 total = IERC20(token).balanceOf(address(this)) + released[token];
//[revocable
        // All that is left has vested
        if (revoked[token]) return total;
//revocable]
        if (block.timestamp < start + cliffDuration) return 0;
        if (block.timestamp >= start + duration) return total;
        return (total * (block.timestamp - start)) / duration;
    }

    function releasableAmount(address token) public view returns (uint256) {
        return vestedAmount(token) - released[token];
    }
}
