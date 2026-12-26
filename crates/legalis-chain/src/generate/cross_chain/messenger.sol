/// What a contract has to offer to get messages from other chains
interface ICrossChainReceiver {
    /// @dev Has to check that `msg.sender` is the messenger, and `sourceChain` and `sender`
    function onCrossChainMessage(uint256 sourceChain, address sender, bytes calldata payload) external;
}

/// @title __NAME__CrossChainMessenger
/// @notice Passes messages between contracts of different chains
/// @dev Relayers read `MessageSent` on one chain and confirm the message at the messenger of
/// the other one. The confirmation that completes the threshold delivers it, once.
/// Trusts: the owner, and the relayers: as many of them as the threshold says can deliver a
/// message that nobody sent, and nothing is delivered without them. They have to wait until a
/// message is final on its chain.
contract __NAME__CrossChainMessenger is Ownable2Step, ReentrancyGuard {
    uint256 public constant MAX_RELAYERS = 32;

    /// @notice A message that was sent from this chain
    struct Message {
        uint256 destChain;
        address sender;
        address receiver;
        bytes payload;
    }

    mapping(uint256 id => Message) private sent;
    uint256 public messageCount;

    /// @notice The messenger of another chain, zero for a chain that is not supported
    mapping(uint256 chainId => address) public remoteMessenger;

    address[] private relayers;
    mapping(address => bool) public trustedRelayers;
    uint256 public threshold;

    mapping(bytes32 messageHash => mapping(address relayer => bool)) public confirmedBy;
    mapping(bytes32 messageHash => bool) public delivered;

    event MessageSent(
        uint256 indexed messageId,
        uint256 indexed destChain,
        address indexed sender,
        address receiver,
        bytes payload
    );
    event MessageConfirmed(bytes32 indexed messageHash, address indexed relayer);
    event MessageReceived(
        bytes32 indexed messageHash, uint256 messageId, uint256 sourceChain, address sender, address receiver
    );
    event RelayerAdded(address indexed relayer);
    event RelayerRemoved(address indexed relayer);
    event ThresholdSet(uint256 threshold);
    event RemoteMessengerSet(uint256 indexed chainId, address messenger);

    constructor(address[] memory firstRelayers, uint256 firstThreshold) Ownable(msg.sender) {
        for (uint256 i = 0; i < firstRelayers.length; i++) {
            _addRelayer(firstRelayers[i]);
        }
        _setThreshold(firstThreshold);
    }

    /// @notice Hands a message to the relayers, who read it from the event
    /// @return messageId Its number among the messages of this messenger
    function sendMessage(uint256 destChain, address receiver, bytes calldata payload)
        external
        returns (uint256 messageId)
    {
        require(remoteMessenger[destChain] != address(0), "Unsupported destination chain");
        require(receiver != address(0), "Invalid receiver");
        messageId = messageCount++;
        sent[messageId] = Message(destChain, msg.sender, receiver, payload);
        emit MessageSent(messageId, destChain, msg.sender, receiver, payload);
    }

    /// @notice Confirms a message of another chain, and delivers it when enough relayers have
    /// @dev When the receiver refuses the message, this call fails as a whole and can be
    /// repeated.
    function receiveMessage(
        uint256 messageId,
        uint256 sourceChain,
        address sender,
        address receiver,
        bytes calldata payload
    ) external nonReentrant {
        require(trustedRelayers[msg.sender], "Not a trusted relayer");
        bytes32 messageHash = hashOf(messageId, sourceChain, sender, receiver, payload);
        require(!delivered[messageHash], "Already delivered");
        require(!confirmedBy[messageHash][msg.sender], "Already confirmed");
        confirmedBy[messageHash][msg.sender] = true;
        emit MessageConfirmed(messageHash, msg.sender);
        if (confirmations(messageHash) >= threshold) {
            delivered[messageHash] = true;
            emit MessageReceived(messageHash, messageId, sourceChain, sender, receiver);
            ICrossChainReceiver(receiver).onCrossChainMessage(sourceChain, sender, payload);
        }
    }

    /// @notice What the relayers confirm: the message with both chains and both messengers
    function hashOf(
        uint256 messageId,
        uint256 sourceChain,
        address sender,
        address receiver,
        bytes calldata payload
    ) public view returns (bytes32) {
        address messenger = remoteMessenger[sourceChain];
        require(messenger != address(0), "Unsupported source chain");
        return keccak256(
            abi.encode(
                messageId, sourceChain, messenger, block.chainid, address(this), sender, receiver, payload
            )
        );
    }

    /// @notice How many of the present relayers have confirmed a message
    function confirmations(bytes32 messageHash) public view returns (uint256 count) {
        for (uint256 i = 0; i < relayers.length; i++) {
            if (confirmedBy[messageHash][relayers[i]]) count++;
        }
    }

    /// @notice A message that was sent from this chain
    function getMessage(uint256 messageId) external view returns (Message memory) {
        require(messageId < messageCount, "No such message");
        return sent[messageId];
    }

    function getRelayers() external view returns (address[] memory) {
        return relayers;
    }

    /// @notice Supports a chain, or no longer when `messenger` is zero
    /// @param messenger The messenger of that chain
    function setRemoteMessenger(uint256 chainId, address messenger) external onlyOwner {
        require(chainId != block.chainid, "Not another chain");
        remoteMessenger[chainId] = messenger;
        emit RemoteMessengerSet(chainId, messenger);
    }

    function addRelayer(address relayer) external onlyOwner {
        _addRelayer(relayer);
    }

    function removeRelayer(address relayer) external onlyOwner {
        require(trustedRelayers[relayer], "Not a trusted relayer");
        require(relayers.length > threshold, "Lower the threshold first");
        trustedRelayers[relayer] = false;
        for (uint256 i = 0; i < relayers.length; i++) {
            if (relayers[i] == relayer) {
                relayers[i] = relayers[relayers.length - 1];
                relayers.pop();
                break;
            }
        }
        emit RelayerRemoved(relayer);
    }

    function setThreshold(uint256 newThreshold) external onlyOwner {
        _setThreshold(newThreshold);
    }

    function _addRelayer(address relayer) private {
        require(relayer != address(0), "Invalid relayer");
        require(!trustedRelayers[relayer], "Already a relayer");
        require(relayers.length < MAX_RELAYERS, "Too many relayers");
        trustedRelayers[relayer] = true;
        relayers.push(relayer);
        emit RelayerAdded(relayer);
    }

    function _setThreshold(uint256 newThreshold) private {
        require(newThreshold > 0 && newThreshold <= relayers.length, "Invalid threshold");
        threshold = newThreshold;
        emit ThresholdSet(newThreshold);
    }
}
