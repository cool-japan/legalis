/// @dev The parts of ILayerZeroEndpointV2 that are needed here
interface ILayerZeroEndpoint {
    struct MessagingParams {
        uint32 dstEid;
        bytes32 receiver;
        bytes message;
        bytes options;
        bool payInLzToken;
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

    function quote(MessagingParams calldata params, address sender)
        external
        view
        returns (MessagingFee memory);

    function send(MessagingParams calldata params, address refundAddress)
        external
        payable
        returns (MessagingReceipt memory);

    function setDelegate(address delegate) external;
}

/// @dev Where a message comes from
struct Origin {
    uint32 srcEid;
    bytes32 sender;
    uint64 nonce;
}

/// @title __NAME__ LayerZero messages
/// @notice Sends messages to, and accepts messages of, the peers of this contract on other chains
/// @dev Chains have the endpoint identifiers of LayerZero 2. Trusts the endpoint and the
/// verifiers that are set there for this contract, by its delegate or by default. Messages may
/// arrive in another order than they were sent. To act on a message, override `_onMessage`: when
/// it reverts, the message can be delivered again.
contract __NAME__LayerZero is Ownable {
    ILayerZeroEndpoint public immutable endpoint;
    /// @notice The contract that messages go to and come from, zero for a chain without one
    mapping(uint32 eid => bytes32 peer) public peers;

    event PeerSet(uint32 eid, bytes32 peer);
    event MessageSent(uint32 indexed dstEid, bytes32 indexed guid, bytes message);
    event MessageReceived(uint32 indexed srcEid, bytes32 indexed guid, bytes message);

    /// @param endpoint_ The LayerZero 2 endpoint of this chain
    constructor(address endpoint_) Ownable(msg.sender) {
        require(endpoint_.code.length > 0, "Endpoint required");
        endpoint = ILayerZeroEndpoint(endpoint_);
        endpoint.setDelegate(msg.sender);
    }

    /// @notice Name the contract on another chain, an address with zeros in front; zero for none
    function setPeer(uint32 eid, bytes32 peer) external onlyOwner {
        peers[eid] = peer;
        emit PeerSet(eid, peer);
    }

    /// @notice Name who may set the verifiers of this contract at the endpoint. Does not change
    /// with the owner
    function setDelegate(address delegate) external onlyOwner {
        endpoint.setDelegate(delegate);
    }

    /// @notice What `sendMessage` costs, in the coin of this chain
    /// @param gasLimit Gas for the receiving contract
    function quoteMessage(uint32 dstEid, bytes calldata message, uint128 gasLimit)
        external
        view
        returns (uint256)
    {
        return endpoint.quote(_params(dstEid, message, gasLimit), address(this)).nativeFee;
    }

    /// @notice Send a message to the peer on another chain. The endpoint returns to the caller what
    /// is paid too much
    function sendMessage(uint32 dstEid, bytes calldata message, uint128 gasLimit)
        external
        payable
        onlyOwner
        returns (bytes32 guid)
    {
        guid = endpoint.send{value: msg.value}(_params(dstEid, message, gasLimit), msg.sender).guid;
        emit MessageSent(dstEid, guid, message);
    }

    function _params(uint32 dstEid, bytes calldata message, uint128 gasLimit)
        private
        view
        returns (ILayerZeroEndpoint.MessagingParams memory)
    {
        bytes32 peer = peers[dstEid];
        require(peer != bytes32(0), "No peer");
        require(gasLimit > 0, "Gas required");
        // Options of type 3 with one for the executor (1), of 17 bytes: gas for lzReceive (1)
        bytes memory options = abi.encodePacked(uint16(3), uint8(1), uint16(17), uint8(1), gasLimit);
        return ILayerZeroEndpoint.MessagingParams(dstEid, peer, message, options, false);
    }

    function _isPeer(Origin calldata origin) private view returns (bool) {
        return origin.sender != bytes32(0) && peers[origin.srcEid] == origin.sender;
    }

    /// @dev Asked by the endpoint before the first message of a sender
    function allowInitializePath(Origin calldata origin) external view returns (bool) {
        return _isPeer(origin);
    }

    /// @dev Zero: messages have no order
    function nextNonce(uint32, bytes32) external pure returns (uint64) {
        return 0;
    }

    /// @dev Called by the endpoint, once for a message that was verified
    function lzReceive(
        Origin calldata origin,
        bytes32 guid,
        bytes calldata message,
        address,
        bytes calldata
    ) external payable {
        require(msg.sender == address(endpoint), "Only the endpoint");
        require(_isPeer(origin), "Not a peer");
        require(msg.value == 0, "Takes no coins");
        emit MessageReceived(origin.srcEid, guid, message);
        _onMessage(origin.srcEid, message);
    }

    function _onMessage(uint32 srcEid, bytes calldata message) internal virtual {}
}
