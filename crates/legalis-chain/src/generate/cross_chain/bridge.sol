/// @title Transfer of tokens through a bridge
/// @dev The parts that do not depend on the bridge. A call takes the exact amount from the
/// caller and passes it to the bridge, or changes nothing: an amount that the bridge would
/// round, a fee of the bridge in tokens and a token that keeps a part of a transfer are
/// refused.
/// Trusts: the owner, who names the bridge of a token and the number that the bridge gives
/// to a chain, and the bridge, from there to the recipient.
abstract contract TokenBridgeAdapter is Ownable2Step, ReentrancyGuard {
    using SafeERC20 for IERC20;

    /// The contract that takes a token, zero for a token that is not supported
    mapping(address token => address) public bridgeOf;
    /// The number that the bridge gives to the chain with an EIP-155 identifier, zero for a
    /// chain that is not supported. The two numbers differ for nearly every chain.
    mapping(uint256 destChain => uint64) public bridgeChainOf;

    event TokenBridged(
        address indexed token,
        address indexed sender,
        uint256 amount,
        uint256 destChain,
        address recipient,
        bytes32 messageId
    );
    event ChainSet(uint256 indexed destChain, uint64 bridgeChain);
    event BridgeSet(address indexed token, address bridge);

    /// Supports a chain, or no longer when `bridgeChain` is zero
    /// @param destChain EIP-155 identifier of the chain
    /// @param bridgeChain The number that the bridge gives to it: see its documentation
    function setChain(uint256 destChain, uint64 bridgeChain) external onlyOwner {
        require(destChain != block.chainid, "Not another chain");
        require(bridgeChain <= _largestChainNumber(), "The bridge has no such chain");
        bridgeChainOf[destChain] = bridgeChain;
        emit ChainSet(destChain, bridgeChain);
    }

    /// Ends the support of a token
    function removeToken(address token) external onlyOwner {
        _setBridge(token, address(0));
    }

    /// The fee in the coin of this chain that `bridgeToken` needs now
    function quote(address token, uint256 amount, uint256 destChain, address recipient)
        external
        view
        returns (uint256)
    {
        (address bridge, uint64 chain) = _route(token, destChain);
        return _fee(bridge, token, amount, chain, recipient);
    }

    /// Takes `amount` of the token from the caller, who has approved it, and passes it to the
    /// bridge for `recipient`. What the call carries beyond the fee goes back to the caller.
    /// @return messageId The identifier that the bridge gives to the transfer
    function bridgeToken(address token, uint256 amount, uint256 destChain, address recipient)
        external
        payable
        nonReentrant
        returns (bytes32 messageId)
    {
        require(amount > 0, "Invalid amount");
        require(recipient != address(0), "Invalid recipient");
        (address bridge, uint64 chain) = _route(token, destChain);
        uint256 fee = _fee(bridge, token, amount, chain, recipient);
        require(msg.value >= fee, "Fee of the bridge not covered");

        IERC20 asset = IERC20(token);
        uint256 held = asset.balanceOf(address(this));
        asset.safeTransferFrom(msg.sender, address(this), amount);
        require(asset.balanceOf(address(this)) == held + amount, "The token kept a part");

        asset.forceApprove(bridge, amount);
        messageId = _send(bridge, token, amount, chain, recipient, fee);
        asset.forceApprove(bridge, 0);
        require(asset.balanceOf(address(this)) == held, "The bridge did not take the amount");

        emit TokenBridged(token, msg.sender, amount, destChain, recipient, messageId);
        if (msg.value > fee) {
            (bool returned, ) = msg.sender.call{value: msg.value - fee}("");
            require(returned, "Refund failed");
        }
    }

    function _setBridge(address token, address bridge) internal {
        bridgeOf[token] = bridge;
        emit BridgeSet(token, bridge);
    }

    function _route(address token, uint256 destChain) private view returns (address bridge, uint64 chain) {
        bridge = bridgeOf[token];
        chain = bridgeChainOf[destChain];
        require(bridge != address(0), "Token not supported");
        require(chain != 0, "Chain not supported");
    }

    function _toBytes32(address account) internal pure returns (bytes32) {
        return bytes32(uint256(uint160(account)));
    }

    /// The largest number that the bridge can give to a chain
    function _largestChainNumber() internal pure virtual returns (uint64);

    function _fee(address bridge, address token, uint256 amount, uint64 chain, address recipient)
        internal
        view
        virtual
        returns (uint256);

    function _send(
        address bridge,
        address token,
        uint256 amount,
        uint64 chain,
        address recipient,
        uint256 fee
    ) internal virtual returns (bytes32 messageId);
}

