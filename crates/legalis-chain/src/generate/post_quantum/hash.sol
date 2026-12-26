/// @title __NAME__ - Quantum-Safe Hashing Contract
/// @notice Register of __FUNCTION__ digests of __BITS__ bits
/// @dev The EVM has no instruction for this function: __GAS__. Off-chain use
/// `digest`, which costs nothing there. What is hashed becomes public with the transaction.
contract __NAME__ {
    /// @notice Length of a digest in bytes
    uint256 public constant DIGEST_LENGTH = __BYTES__;
__SALT_FIELD__
    struct HashMetadata {
        uint256 timestamp;
        address creator;
        /// @dev Whether somebody has shown the data again
        bool verified;
    }

    /// @notice The digest of each entry
    mapping(bytes32 => bytes) public hashes;
    mapping(bytes32 => HashMetadata) public hashMetadata;

    event HashComputed(bytes32 indexed dataId, address indexed creator, bytes hashValue);
    event HashVerified(bytes32 indexed dataId, bool valid);

    constructor(__SALT_PARAMETER__) {__SALT_SETUP__}

    /// @notice Hash data and enter the digest; an entry is never overwritten
    function computeHash(bytes32 dataId, bytes calldata data) external returns (bytes memory hashValue) {
        require(hashes[dataId].length == 0, "Entry exists");
        hashValue = digest(data);
        hashes[dataId] = hashValue;
        hashMetadata[dataId] = HashMetadata(block.timestamp, msg.sender, false);
        emit HashComputed(dataId, msg.sender, hashValue);
    }

    /// @notice Whether the data has the digest of the entry
    function verifyHash(bytes32 dataId, bytes calldata data) external returns (bool valid) {
        bytes memory entry = hashes[dataId];
        require(entry.length > 0, "Hash not found");
        valid = keccak256(digest(data)) == keccak256(entry);
        if (valid) {
            hashMetadata[dataId].verified = true;
        }
        emit HashVerified(dataId, valid);
    }

    /// @notice Get hash metadata
    function getHashMetadata(bytes32 dataId) external view returns (HashMetadata memory) {
        return hashMetadata[dataId];
    }

    /// @notice __DIGEST_NOTICE__
    function digest(bytes memory data) public __DIGEST_KIND__ returns (bytes memory out) {
__DIGEST_BODY__    }

