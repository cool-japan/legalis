/// @title __NAME__ - Portable Legal Status Contract
/// @notice Manages __TYPE__ status
/// @dev The contract records what __WHO__; it does not examine it
contract __NAME__ {
    /// @notice Legal status record
    struct LegalStatus {
        bytes32 statusHash;
        address holder;
        uint256 issuedAt;
        uint256 expiresAt;
        string jurisdiction;
        bool active;
    }

    mapping(address => LegalStatus) public statuses;
    address public immutable admin;
__STATE__
    event StatusIssued(address indexed holder, bytes32 indexed statusHash, string jurisdiction);
    event StatusRevoked(address indexed holder);
__EVENTS__
    modifier onlyAdmin() {
        require(msg.sender == admin, "Not authorized");
        _;
    }

    constructor() {
        admin = msg.sender;
    }
__ATTEST__
    /// @notice Issue legal status__ISSUE_NOTE__
    /// @param validityPeriod Seconds from the issue to the expiry
    function issueStatus(
        address holder,
        bytes32 statusHash,
        uint256 validityPeriod,
        string calldata jurisdiction
    ) external__ISSUE_MODIFIER__ {
        require(holder != address(0), "Holder required");
        require(validityPeriod > 0, "Validity required");
        require(!isValid(holder), "Status already exists");
__ISSUE__        statuses[holder] = LegalStatus({
            statusHash: statusHash,
            holder: holder,
            issuedAt: block.timestamp,
            expiresAt: block.timestamp + validityPeriod,
            jurisdiction: jurisdiction,
            active: true
        });
        emit StatusIssued(holder, statusHash, jurisdiction);
    }

    /// @notice Revoke a status__REVOKE_NOTE__
    function revokeStatus(address holder) external {
        require(__MAY_REVOKE__);
        require(isValid(holder), "No valid status");
        statuses[holder].active = false;
        emit StatusRevoked(holder);
    }

    /// @notice Whether the holder has a status that is neither revoked nor expired
    function isValid(address holder) public view returns (bool) {
        return statuses[holder].active && block.timestamp < statuses[holder].expiresAt;
    }
__BORDER__}
