/// The part of a Hyperlane warp route that is needed here
interface IWarpRoute {
    struct Quote {
        address token;
        uint256 amount;
    }

    function token() external view returns (address);

    function quoteTransferRemote(uint32 destination, bytes32 recipient, uint256 amount)
        external
        view
        returns (Quote[] memory quotes);

    function transferRemote(uint32 destination, bytes32 recipient, uint256 amount)
        external
        payable
        returns (bytes32);
}

/// @title __NAME__BridgeAdapter
/// @notice Sends tokens to other chains through their Hyperlane warp routes
/// @dev Chains have the domains of Hyperlane. A route that charges more tokens than the
/// amount, or its fee in another token, is refused.
contract __NAME__BridgeAdapter is TokenBridgeAdapter {
    constructor() Ownable(msg.sender) {}

    /// Supports the token of a warp route, which has to be an ERC-20
    function setWarpRoute(address route) external onlyOwner {
        address token = IWarpRoute(route).token();
        require(token != address(0), "The route is for the coin of the chain");
        _setBridge(token, route);
    }

    function _largestChainNumber() internal pure override returns (uint64) {
        return type(uint32).max;
    }

    function _fee(address bridge, address token, uint256 amount, uint64 chain, address recipient)
        internal
        view
        override
        returns (uint256 fee)
    {
        IWarpRoute.Quote[] memory quotes =
            IWarpRoute(bridge).quoteTransferRemote(uint32(chain), _toBytes32(recipient), amount);
        uint256 tokens = 0;
        for (uint256 i = 0; i < quotes.length; i++) {
            if (quotes[i].token == address(0)) {
                fee += quotes[i].amount;
            } else if (quotes[i].token == token) {
                tokens += quotes[i].amount;
            } else {
                require(quotes[i].amount == 0, "The route charges another token");
            }
        }
        require(tokens == amount, "The route charges a fee in tokens");
    }

    function _send(
        address bridge,
        address,
        uint256 amount,
        uint64 chain,
        address recipient,
        uint256 fee
    ) internal override returns (bytes32) {
        return IWarpRoute(bridge).transferRemote{value: fee}(uint32(chain), _toBytes32(recipient), amount);
    }
}
