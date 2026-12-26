/// @dev The parts of the Axelar gateway that are needed here
interface IAxelarGateway {
    function callContract(
        string calldata destinationChain,
        string calldata contractAddress,
        bytes calldata payload
    ) external;

    function validateContractCall(
        bytes32 commandId,
        string calldata sourceChain,
        string calldata sourceAddress,
        bytes32 payloadHash
    ) external returns (bool);
}

/// @dev The parts of the Axelar gas service that are needed here
interface IAxelarGasService {
    function estimateGasFee(
        string calldata destinationChain,
        string calldata destinationAddress,
        bytes calldata payload,
        uint256 executionGasLimit,
        bytes calldata params
    ) external view returns (uint256 gasEstimate);

    function payGas(
        address sender,
        string calldata destinationChain,
        string calldata destinationAddress,
        bytes calldata payload,
        uint256 executionGasLimit,
        bool estimateOnChain,
        address refundAddress,
        bytes calldata params
    ) external payable;
}

/// @title __NAME__ Axelar messages
/// @notice Calls, and accepts calls of, the peers of this contract on other chains
/// @dev Chains have the names of Axelar, and addresses are texts. They are compared letter by
/// letter, capitals too: name a peer exactly as the gateway reports the sender of its calls, or
/// they are refused. Trusts the gateway, which its validators control. To act on a call, override
/// `_onCall`: when it reverts, the call can be delivered again.
contract __NAME__Axelar is Ownable {
    IAxelarGateway public immutable gateway;
    IAxelarGasService public immutable gasService;
    /// @notice The contract that calls go to and come from, empty for a chain without one
    mapping(string chain => string peer) public peers;

    event PeerSet(string chain, string peer);
    event CrossChainCall(string destinationChain, bytes payload);
    event CallReceived(bytes32 indexed commandId, string sourceChain, bytes payload);

    constructor(address gateway_, address gasService_) Ownable(msg.sender) {
        require(gateway_.code.length > 0, "Gateway required");
        require(gasService_.code.length > 0, "Gas service required");
        gateway = IAxelarGateway(gateway_);
        gasService = IAxelarGasService(gasService_);
    }

    /// @notice Name the contract on another chain; an empty text for none
    function setPeer(string calldata chain, string calldata peer) external onlyOwner {
        peers[chain] = peer;
        emit PeerSet(chain, peer);
    }

    /// @notice What `callRemote` costs at least, in the coin of this chain
    /// @param gasLimit Gas for the receiving contract
    function quoteCall(string calldata destinationChain, bytes calldata payload, uint256 gasLimit)
        external
        view
        returns (uint256)
    {
        return gasService.estimateGasFee(
            destinationChain, _peer(destinationChain), payload, gasLimit, ""
        );
    }

    /// @notice Call the peer on another chain. The payment is for the validators and for carrying
    /// out the call; less than the estimate is refused, and the service refunds the caller
    function callRemote(string calldata destinationChain, bytes calldata payload, uint256 gasLimit)
        external
        payable
        onlyOwner
    {
        require(gasLimit > 0, "Gas required");
        string memory peer = _peer(destinationChain);
        emit CrossChainCall(destinationChain, payload);
        gasService.payGas{value: msg.value}(
            address(this), destinationChain, peer, payload, gasLimit, true, msg.sender, ""
        );
        gateway.callContract(destinationChain, peer, payload);
    }

    function _peer(string calldata chain) private view returns (string memory peer) {
        peer = peers[chain];
        require(bytes(peer).length > 0, "No peer");
    }

    /// @notice Deliver a call. Anybody can; the gateway accepts each approved call once
    function execute(
        bytes32 commandId,
        string calldata sourceChain,
        string calldata sourceAddress,
        bytes calldata payload
    ) external {
        require(
            keccak256(bytes(_peer(sourceChain))) == keccak256(bytes(sourceAddress)), "Not a peer"
        );
        require(
            gateway.validateContractCall(commandId, sourceChain, sourceAddress, keccak256(payload)),
            "Not approved by the gateway"
        );
        emit CallReceived(commandId, sourceChain, payload);
        _onCall(sourceChain, payload);
    }

    function _onCall(string calldata sourceChain, bytes calldata payload) internal virtual {}
}
