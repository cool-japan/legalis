/// @title __NAME__ - Lattice-Based Cryptography Contract
/// @notice Keeps data encrypted for the holder of a __SCHEME__ key__KEM_NOTICE__
/// @dev All encryption, encapsulation and decapsulation happens off-chain. The contract cannot
/// tell whether a ciphertext or a capsule is well-formed beyond its length
contract __NAME__ {
    /// @notice Bytes of a public key of __SCHEME__
    uint256 public constant PUBLIC_KEY_LENGTH = __KEY_LENGTH__;

    /// @notice Who can decrypt: the deployer, who supplied the key
    address public immutable keyHolder;
    /// @notice Lattice public key
    bytes public latticePublicKey;

    /// @notice Encrypted data storage
    mapping(bytes32 => bytes) public encryptedData;
    mapping(bytes32 => address) public submitterOf;

    event KeyGenerated(bytes32 indexed keyId, uint256 keyLength);
    event DataEncrypted(bytes32 indexed dataId, address indexed submitter);
    event DataDecrypted(bytes32 indexed dataId, uint256 timestamp);
__KEM_STATE__
    constructor(bytes memory _publicKey__KEM_PARAMETER__) {
        require(_publicKey.length == PUBLIC_KEY_LENGTH, "Invalid public key");
        keyHolder = msg.sender;
        latticePublicKey = _publicKey;
__KEM_SETUP__        emit KeyGenerated(keccak256(_publicKey), _publicKey.length);
    }

    /// @notice Store data that was encrypted off-chain for the public key; never overwritten
    function storeEncryptedData(bytes32 dataId, bytes calldata ciphertext) external {
        require(ciphertext.length > 0, "Empty ciphertext");
        require(encryptedData[dataId].length == 0, "Entry exists");
        encryptedData[dataId] = ciphertext;
        submitterOf[dataId] = msg.sender;
        emit DataEncrypted(dataId, msg.sender);
    }

    /// @notice Retrieve encrypted data
    function getEncryptedData(bytes32 dataId) external view returns (bytes memory) {
        return encryptedData[dataId];
    }

    /// @notice The key holder declares to have decrypted an entry
    function recordDecryption(bytes32 dataId) external {
        require(msg.sender == keyHolder, "Not authorized");
        require(encryptedData[dataId].length > 0, "Data not found");
        emit DataDecrypted(dataId, block.timestamp);
    }
__KEM_FUNCTIONS__}
