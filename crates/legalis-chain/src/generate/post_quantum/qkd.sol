/// @title __NAME__ - Quantum Key Distribution Contract
/// @notice Follows the keys that a __PROTOCOL__ link distributes, by their hashes
/// @dev The keys stay with the two ends of the link. The system that manages it signs, as a
/// registered signer, a report about every new key; the contract believes the report
contract __NAME__ is AttestedStatements {
    string public constant PROTOCOL = "__PROTOCOL__";
    /// @notice Blocks between two keys
    uint256 public constant REFRESH_INTERVAL = __INTERVAL__;

    /// @notice Hash of the key in use; the key itself never goes on the chain
    bytes32 public currentKeyHash;
    uint256 public lastRefreshBlock;
    /// @notice Number of the key in use, 0 before the first one
    uint256 public keyVersion;
    /// @notice Hash of every key by its number
    mapping(uint256 => bytes32) public keyHistory;
    mapping(bytes32 => bool) public keyKnown;
    /// @notice Who may hand in reports
    mapping(address => bool) public authorizedParties;
__ENTROPY_STATE__
__DECLARATION__
    event KeyRefreshed(bytes32 indexed newKeyHash, uint256 indexed version, uint256 timestamp);
    event PartyAuthorized(address indexed party);
    event PartyRevoked(address indexed party);

    constructor(__PARAMETER__) __INITIALIZER__ {
        authorizedParties[msg.sender] = true;
        emit PartyAuthorized(msg.sender);
    }

    /// @notice Take over a new key with the signed report about it
    /// @param newKeyHash Hash of the new key__ENTROPY_NOTE__
    function refreshKey(
        bytes32 newKeyHash,
__ENTROPY_PARAMETER__        uint256 deadline,
        bytes calldata signature
    ) external {
        require(authorizedParties[msg.sender], "Not authorized");
        require(needsRefresh(), "Too soon to refresh");
        require(newKeyHash != bytes32(0), "Invalid key hash");
        require(!keyKnown[newKeyHash], "Key used before");
__ENTROPY_CHECK____REQUIRE__
        keyVersion += 1;
        currentKeyHash = newKeyHash;
        keyKnown[newKeyHash] = true;
        keyHistory[keyVersion] = newKeyHash;
        lastRefreshBlock = block.number;
__ENTROPY_RECORD__        emit KeyRefreshed(newKeyHash, keyVersion, block.timestamp);
    }

    /// @notice Let a party hand in reports
    function authorizeParty(address party) external {
        require(msg.sender == signerAdmin, "Not authorized");
        require(party != address(0), "Invalid address");
        authorizedParties[party] = true;
        emit PartyAuthorized(party);
    }

    /// @notice Revoke party authorization
    function revokeParty(address party) external {
        require(msg.sender == signerAdmin, "Not authorized");
        authorizedParties[party] = false;
        emit PartyRevoked(party);
    }

    /// @notice Whether a new key is due
    function needsRefresh() public view returns (bool) {
        return keyVersion == 0 || block.number >= lastRefreshBlock + REFRESH_INTERVAL;
    }
}
