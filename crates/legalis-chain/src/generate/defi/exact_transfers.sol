/// @dev Takes tokens and refuses those that deliver less than was sent
abstract contract ExactTransfers is ReentrancyGuard {
    using SafeERC20 for IERC20;

    function _pull(IERC20 token, uint256 amount) internal {
        if (amount == 0) return;
        uint256 balance = token.balanceOf(address(this));
        token.safeTransferFrom(msg.sender, address(this), amount);
        require(token.balanceOf(address(this)) - balance == amount, "Token takes a fee");
    }
}

