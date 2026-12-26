/// The part of the Wormhole core contract that is needed here
interface IWormhole {
    function messageFee() external view returns (uint256);
}

/// The part of the Wormhole Token Bridge that is needed here
interface IWormholeTokenBridge {
    function wormhole() external view returns (IWormhole);

    function transferTokens(
        address token,
        uint256 amount,
        uint16 recipientChain,
        bytes32 recipient,
        uint256 arbiterFee,
        uint32 nonce
    ) external payable returns (uint64 sequence);
}

/// @title __NAME__BridgeAdapter
/// @notice Sends tokens to other chains through the Wormhole Token Bridge
/// @dev Chains have the numbers of Wormhole. The bridge moves at most 8 decimals: an amount
/// with more is refused. On the other chain somebody has to redeem the transfer
/// (`completeTransfer`) with the message that the guardians have signed; it is found by the
/// Token Bridge of this chain and the sequence number, which is `messageId` here.
contract __NAME__BridgeAdapter is TokenBridgeAdapter {
    IWormholeTokenBridge public immutable bridge;

    /// @param tokenBridge The Token Bridge (not the core contract) on this chain
    constructor(IWormholeTokenBridge tokenBridge) Ownable(msg.sender) {
        require(address(tokenBridge.wormhole()) != address(0), "Not a Token Bridge");
        bridge = tokenBridge;
    }

    function addToken(address token) external onlyOwner {
        require(token.code.length > 0, "Not a contract");
        _setBridge(token, address(bridge));
    }

    function _largestChainNumber() internal pure override returns (uint64) {
        return type(uint16).max;
    }

    function _fee(address, address, uint256, uint64, address) internal view override returns (uint256) {
        return bridge.wormhole().messageFee();
    }

    function _send(address, address token, uint256 amount, uint64 chain, address recipient, uint256 fee)
        internal
        override
        returns (bytes32)
    {
        uint64 sequence = bridge.transferTokens{value: fee}(
            token, amount, uint16(chain), _toBytes32(recipient), 0, 0
        );
        return bytes32(uint256(sequence));
    }
}
