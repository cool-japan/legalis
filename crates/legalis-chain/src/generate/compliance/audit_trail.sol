import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
//[proof
import {MerkleProof} from "@openzeppelin/contracts/utils/cryptography/MerkleProof.sol";
//proof]

/// @title AuditTrail
/// @notice A log to which entries are added and from which none is taken
//[proof
/// @dev Each entry has the digest of the one before it. `chainHash` covers all of them: who has
/// noted it elsewhere can show that nothing before it was changed.
//proof]
contract AuditTrail is AccessControl {
    bytes32 public constant AUDITOR_ROLE = keccak256("AUDITOR");
    bytes32 public constant LOGGER_ROLE = keccak256("LOGGER");

    enum EventType { Create, Update, Delete, Access, Transfer, Admin }
    enum Severity { Info, Warning, Critical }

    struct AuditEvent {
        uint256 id;
        EventType eventType;
        Severity severity;
        address actor;
        uint256 timestamp;
        bytes32 dataHash;
        /// keccak256 of the payload
        bytes32 payloadHash;
//[proof
        bytes32 previousHash;
//proof]
        bytes payload;
    }

    AuditEvent[] private _auditLog;
//[proof
    /// @notice The digest of the newest entry, which covers all before it
    bytes32 public chainHash = keccak256("GENESIS");
    mapping(uint256 => bytes32) public merkleRoots;
//proof]

    /// @notice Payloads stay for ever. Otherwise an auditor can remove one after the retention;
    /// its digest stays
    bool public constant immutableEnabled = __IMMUTABLE__;
    /// @notice The contract logs changes of its own roles too
    bool public constant comprehensiveEnabled = __COMPREHENSIVE__;
    /// @notice Entries can have a payload. Otherwise they have digests only
    bool public constant includeSensitiveData = __SENSITIVE__;
    /// @notice Days for which a payload is kept at least
    uint256 public constant retentionDays = __RETENTION__;
    /// @notice Payloads have to be encrypted. Everybody can read a payload, and the contract
    /// cannot tell: the logger answers for it
    bool public constant encryptedEnabled = __ENCRYPTED__;
    bool public constant cryptographicProofEnabled = __PROOF__;

    event AuditEventLogged(
        uint256 indexed eventId,
        EventType indexed eventType,
        address indexed actor,
        bytes32 dataHash
    );
//[proof
    event MerkleRootUpdated(uint256 indexed batchId, bytes32 merkleRoot);
//proof]
//[purge
    event PayloadRemoved(uint256 indexed eventId, address indexed auditor);
//purge]

    constructor() {
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(AUDITOR_ROLE, msg.sender);
        _grantRole(LOGGER_ROLE, msg.sender);
    }

    /// @notice Log audit event
    /// @param dataHash Digest of what the entry is about. Digests of personal data need a salt
//[payload
    /// @param payload More about it, for everybody to read
//payload]
//[encrypted
    /// @param encrypted The logger states that the payload is encrypted
//encrypted]
    function logEvent(
//[encrypted
        bytes calldata payload,
        bool encrypted,
//encrypted]
//[open
        bytes calldata payload,
//open]
        EventType eventType,
        Severity severity,
        bytes32 dataHash
    ) external onlyRole(LOGGER_ROLE) returns (uint256) {
        require(eventType != EventType.Admin || !comprehensiveEnabled, "The contract logs these");
//[encrypted
        require(encrypted || payload.length == 0, "Payload not encrypted");
//encrypted]
//[payload
        return _log(eventType, severity, dataHash, payload);
//payload]
//[!payload
        return _log(eventType, severity, dataHash, "");
//!payload]
    }

    function _log(EventType eventType, Severity severity, bytes32 dataHash, bytes memory payload)
        private
        returns (uint256 eventId)
    {
        eventId = _auditLog.length;
        AuditEvent storage entry = _auditLog.push();
        entry.id = eventId;
        entry.eventType = eventType;
        entry.severity = severity;
        entry.actor = msg.sender;
        entry.timestamp = block.timestamp;
        entry.dataHash = dataHash;
        entry.payloadHash = keccak256(payload);
        entry.payload = payload;
//[proof
        entry.previousHash = chainHash;
        chainHash = entryHash(eventId);
//proof]
        emit AuditEventLogged(eventId, eventType, msg.sender, dataHash);
    }
//[comprehensive

    /// @dev Changes of the roles go into the log
    function _grantRole(bytes32 role, address account) internal override returns (bool granted) {
        granted = super._grantRole(role, account);
        if (granted) {
            _log(EventType.Admin, Severity.Warning, keccak256(abi.encode("grant", role, account)), "");
        }
    }

    function _revokeRole(bytes32 role, address account) internal override returns (bool revoked) {
        revoked = super._revokeRole(role, account);
        if (revoked) {
            _log(EventType.Admin, Severity.Warning, keccak256(abi.encode("revoke", role, account)), "");
        }
    }
//comprehensive]

    /// @notice An entry of the log
    function auditLog(uint256 eventId) external view returns (AuditEvent memory) {
        require(eventId < _auditLog.length, "Invalid event ID");
        return _auditLog[eventId];
    }
//[proof

    /// @notice The digest of an entry: of every field, the payload by its digest, and of the
    /// entry before it
    function entryHash(uint256 eventId) public view returns (bytes32) {
        require(eventId < _auditLog.length, "Invalid event ID");
        AuditEvent storage entry = _auditLog[eventId];
        return keccak256(
            abi.encode(
                entry.previousHash,
                entry.id,
                entry.eventType,
                entry.severity,
                entry.actor,
                entry.timestamp,
                entry.dataHash,
                entry.payloadHash
            )
        );
    }

    /// @notice Whether the entries from `fromEvent` to `toEvent`, both included, fit together
    /// and with what comes after them
    function verifyChain(uint256 fromEvent, uint256 toEvent) external view returns (bool) {
        uint256 count = _auditLog.length;
        require(fromEvent <= toEvent && toEvent < count, "Invalid range");
        for (uint256 i = fromEvent; i <= toEvent; i++) {
            bytes32 next = i + 1 < count ? _auditLog[i + 1].previousHash : chainHash;
            if (entryHash(i) != next) return false;
            if (_auditLog[i].payload.length > 0) {
                if (keccak256(_auditLog[i].payload) != _auditLog[i].payloadHash) return false;
            }
        }
        return true;
    }

    /// @notice Create Merkle root for batch, once
    /// @dev The tree is that of `verifyInclusion`: leaves are hashed twice and pairs sorted; a
    /// node without a partner goes up as it is
    function createMerkleRoot(uint256 batchId, uint256[] calldata eventIds)
        external
        onlyRole(AUDITOR_ROLE)
    {
        require(eventIds.length > 0, "Empty batch");
        require(merkleRoots[batchId] == bytes32(0), "Batch exists");
        bytes32[] memory level = new bytes32[](eventIds.length);
        for (uint256 i = 0; i < eventIds.length; i++) {
            level[i] = _leaf(eventIds[i]);
        }
        uint256 length = level.length;
        while (length > 1) {
            for (uint256 i = 0; i < length; i += 2) {
                level[i / 2] = i + 1 < length ? _pair(level[i], level[i + 1]) : level[i];
            }
            length = (length + 1) / 2;
        }
        merkleRoots[batchId] = level[0];
        emit MerkleRootUpdated(batchId, level[0]);
    }

    /// @notice Whether an entry belongs to a batch
    function verifyInclusion(uint256 batchId, uint256 eventId, bytes32[] calldata proof)
        external
        view
        returns (bool)
    {
        bytes32 root = merkleRoots[batchId];
        return root != bytes32(0) && MerkleProof.verifyCalldata(proof, root, _leaf(eventId));
    }

    function _leaf(uint256 eventId) private view returns (bytes32) {
        return keccak256(bytes.concat(entryHash(eventId)));
    }

    function _pair(bytes32 a, bytes32 b) private pure returns (bytes32) {
        return a < b ? keccak256(abi.encode(a, b)) : keccak256(abi.encode(b, a));
    }
//proof]
//[purge

    /// @notice Removes the payload of an entry after the retention. It stays in the history of
    /// the chain
    function removePayload(uint256 eventId) external onlyRole(AUDITOR_ROLE) {
        require(eventId < _auditLog.length, "Invalid event ID");
        AuditEvent storage entry = _auditLog[eventId];
        require(entry.payload.length > 0, "No payload");
        require(block.timestamp >= entry.timestamp + retentionDays * 1 days, "Retention not over");
        delete entry.payload;
        emit PayloadRemoved(eventId, msg.sender);
    }
//purge]

    /// @notice Get audit events by actor
    /// @dev Reads the whole log: for calls from outside of the chain
    function getEventsByActor(address actor) external view returns (uint256[] memory) {
        uint256[] memory found = new uint256[](_auditLog.length);
        uint256 count;
        for (uint256 i = 0; i < _auditLog.length; i++) {
            if (_auditLog[i].actor == actor) found[count++] = i;
        }
        return _first(found, count);
    }

    /// @notice Get audit events by type
    /// @dev Reads the whole log: for calls from outside of the chain
    function getEventsByType(EventType eventType) external view returns (uint256[] memory) {
        uint256[] memory found = new uint256[](_auditLog.length);
        uint256 count;
        for (uint256 i = 0; i < _auditLog.length; i++) {
            if (_auditLog[i].eventType == eventType) found[count++] = i;
        }
        return _first(found, count);
    }

    /// @notice Get total event count
    function getTotalEvents() external view returns (uint256) {
        return _auditLog.length;
    }

    function _first(uint256[] memory all, uint256 count) private pure returns (uint256[] memory out) {
        out = new uint256[](count);
        for (uint256 i = 0; i < count; i++) {
            out[i] = all[i];
        }
    }
}
