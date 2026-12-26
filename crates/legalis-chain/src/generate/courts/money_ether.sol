    /// @dev Takes ether from the caller; what is too much can be withdrawn again
    function _take(uint256 amount) private {
        require(msg.value >= amount, "Insufficient payment");
        if (msg.value > amount) {
            credits[msg.sender] += msg.value - amount;
        }
    }

    function _pay(address account, uint256 amount) private {
        (bool success, ) = account.call{value: amount}("");
        require(success, "Payment failed");
    }
