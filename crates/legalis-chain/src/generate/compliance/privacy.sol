import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

/// @title GdprCompliantDataVault
/// @notice A register of personal data that a controller keeps elsewhere: digests, purposes and
/// consent
/// @dev Nothing is ever deleted from the history of a chain. Store no personal data here, and
/// no plain hash of it, which can be guessed: a digest with a random salt that is kept with
/// the data says nothing any more once both are deleted. The register shows what a person
/// asked for; that the controller does it with the data itself is not seen here.
contract GdprCompliantDataVault is Ownable {
    constructor() Ownable(msg.sender) {}

    struct PersonalData {
        bytes32 dataHash;
        uint256 timestamp;
        /// keccak256 of the text of the purpose
        bytes32 purposeId;
        bool erased;
    }

    mapping(address => mapping(uint256 => PersonalData)) public userData;
    mapping(address => uint256) public dataCount;
    /// @notice When a person has consented to a purpose, 0 without consent
    mapping(address => mapping(bytes32 => uint256)) public consentGivenAt;
//[purposes
    /// @notice The purposes that the controller has declared
    mapping(bytes32 => bool) public purposes;
//purposes]
//[minimal
    /// @notice The record that a person has for a purpose, plus one
    mapping(address => mapping(bytes32 => uint256)) private _recordFor;
//minimal]

    bool public constant rightToErasureEnabled = __ERASURE__;
    bool public constant rightToPortabilityEnabled = __PORTABILITY__;
    bool public constant rightToRectificationEnabled = __RECTIFICATION__;
    /// @notice Data is stored and used for declared purposes only
    bool public constant purposeLimitationEnabled = __PURPOSES__;
    /// @notice No more than one record per person and purpose
    bool public constant dataMinimizationEnabled = __MINIMAL__;
    /// @notice Data is stored and used with consent only
    bool public constant consentManagementEnabled = __CONSENT__;

//[purposes
    event PurposeDeclared(bytes32 indexed purposeId, string purpose);
    event PurposeWithdrawn(bytes32 indexed purposeId);
//purposes]
    event DataStored(address indexed user, uint256 indexed dataId, bytes32 indexed purposeId);
    event DataProcessed(address indexed user, uint256 indexed dataId, bytes32 indexed purposeId);
//[erasure
    event DataErased(address indexed user, uint256 indexed dataId);
//erasure]
//[rectification
    event DataRectified(address indexed user, uint256 indexed dataId);
//rectification]
//[consent
    event ConsentGiven(address indexed user, bytes32 indexed purposeId);
    event ConsentRevoked(address indexed user, bytes32 indexed purposeId);
//consent]
//[purposes

    /// @notice Declares what data may be stored and used for
    function declarePurpose(string calldata purpose) external onlyOwner returns (bytes32 purposeId) {
        require(bytes(purpose).length > 0, "Invalid purpose");
        purposeId = keccak256(bytes(purpose));
        purposes[purposeId] = true;
        emit PurposeDeclared(purposeId, purpose);
    }

    /// @notice Ends a purpose: data stored for it cannot be used any more
    function withdrawPurpose(bytes32 purposeId) external onlyOwner {
        require(purposes[purposeId], "Unknown purpose");
        purposes[purposeId] = false;
        emit PurposeWithdrawn(purposeId);
    }
//purposes]

    /// @dev Whether data of a person may be stored or used for a purpose now
    function _requireLawful(
//[consent
        address user,
//consent]
//[!consent
        address,
//!consent]
        bytes32 purposeId
    ) private view {
//[purposes
        require(purposes[purposeId], "Unknown purpose");
//purposes]
//[consent
        require(consentGivenAt[user][purposeId] != 0, "Consent required");
//consent]
    }

    /// @notice Store the salted digest of one's data for a purpose
    function storeData(bytes32 dataHash, bytes32 purposeId) external returns (uint256 dataId) {
        require(dataHash != bytes32(0) && purposeId != bytes32(0), "Invalid data");
        _requireLawful(msg.sender, purposeId);
        dataId = dataCount[msg.sender]++;
//[minimal
        require(_recordFor[msg.sender][purposeId] == 0, "Data stored for this purpose already");
        _recordFor[msg.sender][purposeId] = dataId + 1;
//minimal]
        userData[msg.sender][dataId] = PersonalData(dataHash, block.timestamp, purposeId, false);
        emit DataStored(msg.sender, dataId, purposeId);
    }

    /// @notice The controller records that it uses data, for the purpose it was stored for
    /// @dev Reverts where it may not: the use has to wait for this call
    function recordProcessing(address user, uint256 dataId, bytes32 purposeId) external onlyOwner {
        PersonalData storage data = _existing(user, dataId);
        require(data.purposeId == purposeId, "Stored for another purpose");
        _requireLawful(user, purposeId);
        emit DataProcessed(user, dataId, purposeId);
    }
//[erasure

    /// @notice Exercise right to erasure (GDPR Article 17)
    /// @dev Takes the record out of the present state. The controller has to delete the data and
    /// the salt
    function eraseMyData(uint256 dataId) external {
//[minimal
        delete _recordFor[msg.sender][_existing(msg.sender, dataId).purposeId];
//minimal]
//[!minimal
        _existing(msg.sender, dataId);
//!minimal]
        userData[msg.sender][dataId] = PersonalData(bytes32(0), 0, bytes32(0), true);
        emit DataErased(msg.sender, dataId);
    }
//erasure]
//[rectification

    /// @notice Exercise right to rectification (GDPR Article 16)
    function rectifyData(uint256 dataId, bytes32 newDataHash) external {
        require(newDataHash != bytes32(0), "Invalid data");
        PersonalData storage data = _existing(msg.sender, dataId);
        data.dataHash = newDataHash;
        data.timestamp = block.timestamp;
        emit DataRectified(msg.sender, dataId);
    }
//rectification]
//[portability

    /// @notice Exercise right to data portability (GDPR Article 20): the records of the caller
    /// @dev These are the digests. The data itself comes from the controller
    function exportMyData() external view returns (PersonalData[] memory) {
        uint256 count = dataCount[msg.sender];
        PersonalData[] memory allData = new PersonalData[](count);
        for (uint256 i = 0; i < count; i++) {
            allData[i] = userData[msg.sender][i];
        }
        return allData;
    }
//portability]
//[consent

    /// @notice Give consent for data processing for one purpose
    function giveConsent(bytes32 purposeId) external {
//[purposes
        require(purposes[purposeId], "Unknown purpose");
//purposes]
        consentGivenAt[msg.sender][purposeId] = block.timestamp;
        emit ConsentGiven(msg.sender, purposeId);
    }

    /// @notice Revoke consent for data processing. Data stored for the purpose cannot be used
    /// any more
    function revokeConsent(bytes32 purposeId) external {
        require(consentGivenAt[msg.sender][purposeId] != 0, "No consent given");
        consentGivenAt[msg.sender][purposeId] = 0;
        emit ConsentRevoked(msg.sender, purposeId);
    }
//consent]

    /// @notice Get data record count for address, erased ones included
    function getDataCount(address user) external view returns (uint256) {
        return dataCount[user];
    }

    function _existing(address user, uint256 dataId) private view returns (PersonalData storage data) {
        require(dataId < dataCount[user], "Invalid data ID");
        data = userData[user][dataId];
        require(!data.erased, "Data erased");
    }
}
