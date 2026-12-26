    /// @dev Takes tokens that the caller approved, exactly the amount
    function _take(uint256 amount) private {
        if (amount == 0) return;
        uint256 balance = feeToken.balanceOf(address(this));
        feeToken.safeTransferFrom(msg.sender, address(this), amount);
        require(feeToken.balanceOf(address(this)) - balance == amount, "Token takes a fee");
    }

    function _pay(address account, uint256 amount) private {
        feeToken.safeTransfer(account, amount);
    }
