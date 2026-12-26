/// The interface of omnichain fungible tokens (OFT) of LayerZero V2
interface IOFT {
    struct SendParam {
        uint32 dstEid;
        bytes32 to;
        uint256 amountLD;
        uint256 minAmountLD;
        bytes extraOptions;
        bytes composeMsg;
        bytes oftCmd;
    }

    struct MessagingFee {
        uint256 nativeFee;
        uint256 lzTokenFee;
    }

    struct MessagingReceipt {
        bytes32 guid;
        uint64 nonce;
        MessagingFee fee;
    }

    struct OFTReceipt {
        uint256 amountSentLD;
        uint256 amountReceivedLD;
    }

    function token() external view returns (address);

    function quoteSend(SendParam calldata sendParam, bool payInLzToken)
        external
        view
        returns (MessagingFee memory);

    function send(SendParam calldata sendParam, MessagingFee calldata fee, address refundAddress)
        external
        payable
        returns (MessagingReceipt memory, OFTReceipt memory);
}

/// @title __NAME__BridgeAdapter
/// @notice Sends tokens to other chains through their OFT contracts of LayerZero V2
/// @dev Chains have endpoint identifiers. An OFT moves a token with fewer decimals, usually 6:
/// an amount with more is refused. The recipient gets the whole amount, or the OFT refuses.
contract __NAME__BridgeAdapter is TokenBridgeAdapter {
    /// Options for the execution on the other chain, needed by an OFT that does not enforce
    /// its own
    mapping(uint256 bridgeChain => bytes) public extraOptions;

    constructor() Ownable(msg.sender) {}

    /// Supports the token of an OFT contract
    function setOft(address oft) external onlyOwner {
        _setBridge(IOFT(oft).token(), oft);
    }

    /// @param bridgeChain Endpoint identifier of the chain
    /// @param options Options in the format of OptionsBuilder
    function setExtraOptions(uint32 bridgeChain, bytes calldata options) external onlyOwner {
        extraOptions[bridgeChain] = options;
    }

    function _largestChainNumber() internal pure override returns (uint64) {
        return type(uint32).max;
    }

    function _transfer(uint256 amount, uint64 chain, address recipient)
        private
        view
        returns (IOFT.SendParam memory)
    {
        return IOFT.SendParam({
            dstEid: uint32(chain),
            to: _toBytes32(recipient),
            amountLD: amount,
            minAmountLD: amount,
            extraOptions: extraOptions[chain],
            composeMsg: "",
            oftCmd: ""
        });
    }

    function _fee(address bridge, address, uint256 amount, uint64 chain, address recipient)
        internal
        view
        override
        returns (uint256)
    {
        return IOFT(bridge).quoteSend(_transfer(amount, chain, recipient), false).nativeFee;
    }

    function _send(
        address bridge,
        address,
        uint256 amount,
        uint64 chain,
        address recipient,
        uint256 fee
    ) internal override returns (bytes32) {
        (IOFT.MessagingReceipt memory receipt, ) = IOFT(bridge).send{value: fee}(
            _transfer(amount, chain, recipient),
            IOFT.MessagingFee({nativeFee: fee, lzTokenFee: 0}),
            msg.sender
        );
        return receipt.guid;
    }
}
