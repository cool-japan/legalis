
    /// @notice Bytes of a capsule of __SCHEME__
    uint256 public constant CAPSULE_LENGTH = __CAPSULE_LENGTH__;

    /// @notice Checks the signatures of the parties; its scheme decides what a signature key is
    IPostQuantumVerifier public immutable pqVerifier;

    /// @dev A key that encapsulates cannot sign, hence two keys
    struct Party {
        bytes encapsulationKey;
        bytes signatureKey;
    }

    struct Session {
        address initiator;
        address responder;
        /// @dev Digest of everything both sides have to agree on
        bytes32 transcript;
        /// @dev keccak256 of the confirmation that only the shared secret gives
        bytes32 confirmationHash;
        bool established;
    }

    mapping(address => Party) private _parties;
    mapping(bytes32 => Session) public sessions;
    /// @notice The capsule of each session
    mapping(bytes32 => bytes) public kemCapsules;

    event PartyRegistered(address indexed party, bytes encapsulationKey, bytes signatureKey);
    event CapsuleStored(bytes32 indexed sessionId, address indexed initiator, address indexed responder);
    event SharedSecretEstablished(bytes32 indexed sessionId);
