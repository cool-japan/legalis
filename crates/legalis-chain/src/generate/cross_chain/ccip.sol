/// The part of the router of Chainlink CCIP that is needed here
interface ICcipRouter {
    struct EVMTokenAmount {
        address token;
        uint256 amount;
    }

    struct EVM2AnyMessage {
        bytes receiver;
        bytes data;
        EVMTokenAmount[] tokenAmounts;
        address feeToken;
        bytes extraArgs;
    }

    function getFee(uint64 destinationChainSelector, EVM2AnyMessage memory message)
        external
        view
        returns (uint256 fee);

    function ccipSend(uint64 destinationChainSelector, EVM2AnyMessage calldata message)
        external
        payable
        returns (bytes32);
}

/// @title __NAME__BridgeAdapter
/// @notice Sends tokens to other chains through Chainlink CCIP
/// @dev Chains have the selectors of CCIP. The fee is paid in the coin of this chain. The
/// message has no data and no gas for the recipient: a contract that receives the tokens is
/// not called. The router keeps an overpayment, so it gets the exact fee.
contract __NAME__BridgeAdapter is TokenBridgeAdapter {
    /// The tag of `GenericExtraArgsV2` (formerly `EVMExtraArgsV2`)
    bytes4 private constant EXTRA_ARGS_V2_TAG = 0x181dcf10;

    ICcipRouter public immutable router;

    constructor(ICcipRouter ccipRouter) Ownable(msg.sender) {
        require(address(ccipRouter).code.length > 0, "Not a contract");
        router = ccipRouter;
    }

    function addToken(address token) external onlyOwner {
        require(token.code.length > 0, "Not a contract");
        _setBridge(token, address(router));
    }

    function _largestChainNumber() internal pure override returns (uint64) {
        return type(uint64).max;
    }

    function _message(address token, uint256 amount, address recipient)
        private
        pure
        returns (ICcipRouter.EVM2AnyMessage memory)
    {
        ICcipRouter.EVMTokenAmount[] memory amounts = new ICcipRouter.EVMTokenAmount[](1);
        amounts[0] = ICcipRouter.EVMTokenAmount({token: token, amount: amount});
        return ICcipRouter.EVM2AnyMessage({
            receiver: abi.encode(recipient),
            data: "",
            tokenAmounts: amounts,
            feeToken: address(0),
            // No gas for a call of the recipient, and execution in any order
            extraArgs: abi.encodeWithSelector(EXTRA_ARGS_V2_TAG, uint256(0), true)
        });
    }

    function _fee(address, address token, uint256 amount, uint64 chain, address recipient)
        internal
        view
        override
        returns (uint256)
    {
        return router.getFee(chain, _message(token, amount, recipient));
    }

    function _send(address, address token, uint256 amount, uint64 chain, address recipient, uint256 fee)
        internal
        override
        returns (bytes32)
    {
        return router.ccipSend{value: fee}(chain, _message(token, amount, recipient));
    }
}
