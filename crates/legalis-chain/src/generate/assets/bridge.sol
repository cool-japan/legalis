import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
import {ECDSA} from "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";
import {EIP712} from "@openzeppelin/contracts/utils/cryptography/EIP712.sol";

__PARTS__/// @title __NAME__
/// @notice Moves tokens between two chains: locked on one, released on the other
/// @dev Deploy it on both chains, and name each the other one with `setPeer`. It creates no
/// tokens: a release comes out of what was locked or added on that chain, and waits when there
/// is not enough. Neither chain sees the other. The validators state what was locked there,
/// `threshold` of them for each release: that many of them together can take everything. The
/// owner can stop the bridge and take its fees, but release nothing.
contract __NAME__ is Ownable, Pausable, EIP712, ExactTransfers {
    using SafeERC20 for IERC20;

    uint256 public constant SOURCE_CHAIN_ID = __SOURCE__;
    uint256 public constant DESTINATION_CHAIN_ID = __DESTINATION__;
    uint256 public constant FEE_BASIS_POINTS = __FEE__;
    uint256 public constant BASIS_POINTS_DIVISOR = 10000;
    uint256 public constant MAX_VALIDATORS = 50;

    bytes32 private constant RELEASE_TYPEHASH = keccak256("Release(bytes32 transferId)");
    bytes32 private constant VALIDATORS_TYPEHASH =
        keccak256("Validators(address[] validators,uint256 threshold,uint256 epoch)");

    /// @notice The chain on the other side
    uint256 public immutable otherChainId;
    /// @notice The bridge on the other side
    address public peer;
    /// @notice The token on the other side that stands for a token here
    mapping(address => address) public remoteToken;

    address[] private _validators;
    mapping(address => bool) public isValidator;
    uint256 public threshold;
    /// @notice Goes up with every change of the validators
    uint256 public epoch;

    uint256 public nonce;
    mapping(bytes32 => bool) public processedTransfers;
    /// @notice What can be released of each token
    mapping(address => uint256) public liquidity;
    mapping(address => uint256) public collectedFees;

    event PeerSet(address peer);
    event TokenAdded(address indexed token, address indexed remote);
    event LiquidityAdded(address indexed token, address indexed from, uint256 amount);
    /// @param amount What is released on the other side
    event TokensLocked(
        bytes32 indexed transferId,
        address indexed token,
        address indexed from,
        address to,
        uint256 amount,
        uint256 nonce
    );
    event TokensReleased(
        bytes32 indexed transferId,
        address indexed token,
        address indexed to,
        uint256 amount
    );
    event FeesWithdrawn(address indexed token, uint256 amount);
    event ValidatorsChanged(address[] validators, uint256 threshold);

    /// @param required Validators that have to sign, more than half of them
__REMOTE_NOTE__    constructor(__REMOTE_PARAMETER__address[] memory validators, uint256 required)
        Ownable(msg.sender)
        EIP712("__NAME__", "1")
    {
        require(
            block.chainid == SOURCE_CHAIN_ID || block.chainid == DESTINATION_CHAIN_ID,
            "Wrong chain"
        );
        otherChainId = block.chainid == SOURCE_CHAIN_ID ? DESTINATION_CHAIN_ID : SOURCE_CHAIN_ID;
        _setValidators(validators, required);
__TOKENS__    }

    /// @notice Names the bridge on the other side, once
    function setPeer(address bridge) external onlyOwner {
        require(peer == address(0), "Peer already set");
        require(bridge != address(0), "Invalid peer");
        peer = bridge;
        emit PeerSet(bridge);
    }

    /// @notice Adds a pair of tokens, for good. Both have to have the same decimals
    function addToken(address token, address remote) external onlyOwner {
        _addToken(token, remote);
    }

    /// @notice Adds tokens that releases can be paid from. They come back only by a release
    function addLiquidity(address token, uint256 amount) external nonReentrant {
        require(remoteToken[token] != address(0), "Token not supported");
        _pull(IERC20(token), amount);
        liquidity[token] += amount;
        emit LiquidityAdded(token, msg.sender, amount);
    }

    /// @notice Locks tokens here for a release on the other side
    /// @param to Recipient on the other side
    /// @param amount Amount to lock, of which the fee is taken
    function lockTokens(address token, address to, uint256 amount)
        external
        whenNotPaused
        nonReentrant
        returns (bytes32 transferId)
    {
        address remote = remoteToken[token];
        require(peer != address(0), "Peer not set");
        require(remote != address(0), "Token not supported");
        require(to != address(0), "Invalid recipient");
        uint256 fee = (amount * FEE_BASIS_POINTS) / BASIS_POINTS_DIVISOR;
        uint256 released = amount - fee;
        require(released > 0, "Amount must be positive");

        _pull(IERC20(token), amount);
        liquidity[token] += released;
        collectedFees[token] += fee;
        uint256 number = nonce++;
        transferId = keccak256(
            abi.encode(block.chainid, otherChainId, address(this), token, remote, to, released, number)
        );
        emit TokensLocked(transferId, token, msg.sender, to, released, number);
    }

    /// @notice Releases tokens that were locked on the other side
    /// @param transferNonce The number of the transfer there
    /// @param signatures EIP-712 signatures of validators, in the order of their addresses
    function releaseTokens(
        address token,
        address to,
        uint256 amount,
        uint256 transferNonce,
        bytes[] calldata signatures
    ) external whenNotPaused nonReentrant {
        require(peer != address(0), "Peer not set");
        require(remoteToken[token] != address(0), "Token not supported");
        bytes32 transferId = releaseId(token, to, amount, transferNonce);
        require(!processedTransfers[transferId], "Transfer already processed");
        _requireSigned(keccak256(abi.encode(RELEASE_TYPEHASH, transferId)), signatures);
        require(liquidity[token] >= amount, "Not enough liquidity");

        processedTransfers[transferId] = true;
        liquidity[token] -= amount;
        IERC20(token).safeTransfer(to, amount);
        emit TokensReleased(transferId, token, to, amount);
    }

    /// @notice The `transferId` that the other side gave to a transfer
    function releaseId(address token, address to, uint256 amount, uint256 transferNonce)
        public
        view
        returns (bytes32)
    {
        return keccak256(
            abi.encode(
                otherChainId,
                block.chainid,
                peer,
                remoteToken[token],
                token,
                to,
                amount,
                transferNonce
            )
        );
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

    /// @notice Takes the fees, and nothing that is locked
    function withdrawFees(address token) external onlyOwner nonReentrant {
        uint256 amount = collectedFees[token];
        require(amount > 0, "No fees");
        collectedFees[token] = 0;
        IERC20(token).safeTransfer(msg.sender, amount);
        emit FeesWithdrawn(token, amount);
    }

    function pause() external onlyOwner {
        _pause();
    }

    function unpause() external onlyOwner {
        _unpause();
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

    function _addToken(address token, address remote) private {
        require(token.code.length > 0 && remote != address(0), "Invalid token");
        require(remoteToken[token] == address(0), "Token already supported");
        remoteToken[token] = remote;
        emit TokenAdded(token, remote);
    }
}
