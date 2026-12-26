import "@openzeppelin/contracts/utils/cryptography/EIP712.sol";
import "@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title __NAME__StateChannel
/// @notice Channels in which two parties pay each other ether off the chain
/// @dev Each payment is a new state of the balances with a higher nonce that both sign. Either
/// party can close the channel alone with the last state; the other one has the challenge period
/// to show a newer one, and has to watch for that.
contract __NAME__StateChannel is EIP712, ReentrancyGuard {
    struct Channel {
        address participant1;
        address participant2;
        uint256 balance1;
        uint256 balance2;
        uint256 nonce;
        /// @dev When a one-sided closing ends; 0 while there is none
        uint256 timeout;
        bool joined;
        bool closed;
    }

    bytes32 public constant STATE_TYPEHASH =
        keccak256("State(bytes32 channelId,uint256 balance1,uint256 balance2,uint256 nonce)");
    bytes32 public constant CLOSE_TYPEHASH =
        keccak256("Close(bytes32 channelId,uint256 balance1,uint256 balance2,uint256 nonce)");
    /// @notice Seconds that the other party has to show a newer state
    uint256 public constant CHALLENGE_PERIOD = 1 days;

    mapping(bytes32 => Channel) public channels;
    uint256 public channelCount;
    /// @notice What `withdraw` pays out
    mapping(address => uint256) public credits;

    event ChannelOpened(bytes32 indexed channelId, address participant1, address participant2, uint256 deposit);
    event ChannelJoined(bytes32 indexed channelId, uint256 deposit);
    event ChannelDisputed(bytes32 indexed channelId, uint256 nonce, uint256 timeout);
    event ChannelClosed(bytes32 indexed channelId, uint256 balance1, uint256 balance2);
    event Withdrawn(address indexed account, uint256 amount);

    constructor() EIP712("__NAME__StateChannel", "1") {}

    /// @notice Open a payment channel with a deposit
    function openChannel(address participant2) external payable returns (bytes32 channelId) {
        require(participant2 != address(0) && participant2 != msg.sender, "Invalid participant");
        channelId = keccak256(abi.encode(block.chainid, address(this), channelCount++));
        Channel storage channel = channels[channelId];
        channel.participant1 = msg.sender;
        channel.participant2 = participant2;
        channel.balance1 = msg.value;
        emit ChannelOpened(channelId, msg.sender, participant2, msg.value);
    }

    /// @notice Join a channel, with a deposit or without. Signed states count from then on.
    function joinChannel(bytes32 channelId) external payable {
        Channel storage channel = channels[channelId];
        require(msg.sender == channel.participant2, "Not the other participant");
        require(!channel.joined && !channel.closed && channel.timeout == 0, "Cannot join");
        channel.joined = true;
        channel.balance2 = msg.value;
        emit ChannelJoined(channelId, msg.value);
    }

    /// @notice What both sign for each payment
    function stateHash(bytes32 channelId, uint256 balance1, uint256 balance2, uint256 nonce)
        public
        view
        returns (bytes32)
    {
        return _hash(STATE_TYPEHASH, channelId, balance1, balance2, nonce);
    }

    /// @notice What both sign to close at once
    function closeHash(bytes32 channelId, uint256 balance1, uint256 balance2, uint256 nonce)
        public
        view
        returns (bytes32)
    {
        return _hash(CLOSE_TYPEHASH, channelId, balance1, balance2, nonce);
    }

    /// @notice Close the channel with mutual agreement
    function closeChannel(
        bytes32 channelId,
        uint256 finalBalance1,
        uint256 finalBalance2,
        uint256 nonce,
        bytes calldata sig1,
        bytes calldata sig2
    ) external {
        Channel storage channel = _open(channelId);
        _checkSigned(
            channel, closeHash(channelId, finalBalance1, finalBalance2, nonce), finalBalance1, finalBalance2, nonce, sig1, sig2
        );
        _close(channelId, channel, finalBalance1, finalBalance2);
    }

    /// @notice Close the channel alone with the balances that the contract knows: the deposits,
    /// if no state was signed
    function startClosing(bytes32 channelId) external {
        Channel storage channel = _open(channelId);
        require(
            msg.sender == channel.participant1 || msg.sender == channel.participant2, "Not a participant"
        );
        require(channel.timeout == 0, "Already closing");
        channel.timeout = block.timestamp + CHALLENGE_PERIOD;
        emit ChannelDisputed(channelId, channel.nonce, channel.timeout);
    }

    /// @notice Show a newer state that both have signed. During a closing it starts the
    /// challenge period again.
    function submitState(
        bytes32 channelId,
        uint256 balance1,
        uint256 balance2,
        uint256 nonce,
        bytes calldata sig1,
        bytes calldata sig2
    ) external {
        Channel storage channel = _open(channelId);
        require(channel.timeout == 0 || block.timestamp < channel.timeout, "Challenge period over");
        _checkSigned(channel, stateHash(channelId, balance1, balance2, nonce), balance1, balance2, nonce, sig1, sig2);
        channel.balance1 = balance1;
        channel.balance2 = balance2;
        channel.nonce = nonce;
        if (channel.timeout != 0) {
            channel.timeout = block.timestamp + CHALLENGE_PERIOD;
            emit ChannelDisputed(channelId, nonce, channel.timeout);
        }
    }

    /// @notice End a one-sided closing after the challenge period
    function finishClosing(bytes32 channelId) external {
        Channel storage channel = _open(channelId);
        require(channel.timeout != 0 && block.timestamp >= channel.timeout, "Challenge period not over");
        _close(channelId, channel, channel.balance1, channel.balance2);
    }

    /// @notice Pay out what the caller is credited with
    function withdraw() external nonReentrant {
        uint256 amount = credits[msg.sender];
        require(amount > 0, "Nothing to withdraw");
        credits[msg.sender] = 0;
        emit Withdrawn(msg.sender, amount);
        (bool sent, ) = msg.sender.call{value: amount}("");
        require(sent, "Transfer failed");
    }

    function _open(bytes32 channelId) private view returns (Channel storage channel) {
        channel = channels[channelId];
        require(channel.participant1 != address(0), "No such channel");
        require(!channel.closed, "Already closed");
    }

    function _hash(bytes32 typeHash, bytes32 channelId, uint256 balance1, uint256 balance2, uint256 nonce)
        private
        view
        returns (bytes32)
    {
        return _hashTypedDataV4(keccak256(abi.encode(typeHash, channelId, balance1, balance2, nonce)));
    }

    function _checkSigned(
        Channel storage channel,
        bytes32 digest,
        uint256 balance1,
        uint256 balance2,
        uint256 nonce,
        bytes calldata sig1,
        bytes calldata sig2
    ) private view {
        require(channel.joined, "Not joined");
        require(nonce > channel.nonce, "Invalid nonce");
        require(balance1 + balance2 == channel.balance1 + channel.balance2, "Not the sum of the deposits");
        require(SignatureChecker.isValidSignatureNow(channel.participant1, digest, sig1), "Invalid sig1");
        require(SignatureChecker.isValidSignatureNow(channel.participant2, digest, sig2), "Invalid sig2");
    }

    function _close(bytes32 channelId, Channel storage channel, uint256 balance1, uint256 balance2) private {
        channel.closed = true;
        channel.balance1 = 0;
        channel.balance2 = 0;
        credits[channel.participant1] += balance1;
        credits[channel.participant2] += balance2;
        emit ChannelClosed(channelId, balance1, balance2);
    }
}
