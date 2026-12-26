/// @notice Contracts on several chains, one of which tells the others what happened on it
/// @dev Deploy one on each chain, and name each the others with `setPeer`. No chain sees another
/// one: the validators state what a contract sent, `threshold` of them for each message. That
/// many of them together can state what never happened, so they have to be independent of each
/// other, and have to wait until a message cannot be taken back by its chain. The owner names
/// the peers and can stop the contract, but can state nothing
abstract contract CrossChainMessages is Ownable, Pausable, EIP712 {
    uint256 public constant MAX_VALIDATORS = 50;
    uint256 public constant MAX_PEERS = 50;

    bytes32 private constant MESSAGE_TYPEHASH = keccak256(
        "Message(uint256 fromChainId,address fromContract,uint256 nonce,bytes32 contentHash)"
    );
    bytes32 private constant VALIDATORS_TYPEHASH =
        keccak256("Validators(address[] validators,uint256 threshold,uint256 epoch)");

    /// @notice The contract on another chain
    mapping(uint256 => address) public peers;
    uint256[] private _peerChains;

    address[] private _validators;
    mapping(address => bool) public isValidator;
    uint256 public threshold;
    /// @notice Goes up with every change of the validators
    uint256 public epoch;

    /// @notice The number of the last message sent to a chain
    mapping(uint256 => uint256) public lastNonce;
    /// @notice Whether the message with a number was received from a chain
    mapping(uint256 => mapping(uint256 => bool)) public received;

    event PeerSet(uint256 indexed chainId, address peer);
    event MessageSent(uint256 indexed toChainId, uint256 indexed nonce, bytes content);
    event MessageReceived(uint256 indexed fromChainId, uint256 indexed nonce, bytes content);
    event ValidatorsChanged(address[] validators, uint256 threshold);

    /// @param required Validators that have to sign, more than half of them
    constructor(address[] memory validators, uint256 required) {
        _setValidators(validators, required);
    }

    /// @notice Names the contract on another chain, once for each chain
    function setPeer(uint256 chainId, address peer) external onlyOwner {
        require(chainId != block.chainid, "Not another chain");
        require(peers[chainId] == address(0), "Peer already set");
        require(peer != address(0), "Invalid peer");
        require(_peerChains.length < MAX_PEERS, "Too many peers");
        peers[chainId] = peer;
        _peerChains.push(chainId);
        emit PeerSet(chainId, peer);
    }

    /// @notice The chains that have a peer
    function peerChains() public view returns (uint256[] memory) {
        return _peerChains;
    }

    /// @notice Changes the validators, with the signatures of the present ones
    function setValidators(address[] calldata validators, uint256 required, bytes[] calldata signatures)
        external
    {
        bytes32 list = keccak256(abi.encodePacked(validators));
        _requireSigned(
            keccak256(abi.encode(VALIDATORS_TYPEHASH, list, required, epoch)),
            signatures
        );
        _setValidators(validators, required);
    }

    function getValidators() external view returns (address[] memory) {
        return _validators;
    }

    function pause() external onlyOwner {
        _pause();
    }

    function unpause() external onlyOwner {
        _unpause();
    }

    /// @dev Everything that leaves this chain is in the event that this writes
    function _send(uint256 toChainId, bytes memory content) internal whenNotPaused {
        require(peers[toChainId] != address(0), "No peer on that chain");
        uint256 number = ++lastNonce[toChainId];
        emit MessageSent(toChainId, number, content);
    }

    /// @dev Fails unless the validators state that the peer sent `content` to this contract, and
    /// for a message that was received before
    /// @param signatures EIP-712 signatures of validators, in the order of their addresses
    function _receive(
        uint256 fromChainId,
        uint256 number,
        bytes memory content,
        bytes[] calldata signatures
    ) internal whenNotPaused {
        address peer = peers[fromChainId];
        require(peer != address(0), "No peer on that chain");
        require(!received[fromChainId][number], "Already received");
        _requireSigned(
            keccak256(
                abi.encode(MESSAGE_TYPEHASH, fromChainId, peer, number, keccak256(content))
            ),
            signatures
        );
        received[fromChainId][number] = true;
        emit MessageReceived(fromChainId, number, content);
    }

    function _requireSigned(bytes32 structHash, bytes[] calldata signatures) private view {
        bytes32 digest = _hashTypedDataV4(structHash);
        require(signatures.length >= threshold, "Not enough signatures");
        address last = address(0);
        for (uint256 i = 0; i < signatures.length; i++) {
            address signer = ECDSA.recover(digest, signatures[i]);
            require(signer > last, "Signatures not in order");
            require(isValidator[signer], "Not a validator");
            last = signer;
        }
    }

    function _setValidators(address[] memory validators, uint256 required) private {
        require(validators.length <= MAX_VALIDATORS, "Too many validators");
        require(
            required <= validators.length && required * 2 > validators.length,
            "Invalid threshold"
        );
        for (uint256 i = 0; i < _validators.length; i++) {
            isValidator[_validators[i]] = false;
        }
        for (uint256 i = 0; i < validators.length; i++) {
            require(validators[i] != address(0) && !isValidator[validators[i]], "Invalid validator");
            isValidator[validators[i]] = true;
        }
        _validators = validators;
        threshold = required;
        epoch++;
        emit ValidatorsChanged(validators, required);
    }
}
