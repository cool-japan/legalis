__ATTESTED__
/// @title __NAME__
/// @notice Register of health records (__KIND__), by the hash of each document
/// @dev The documents stay off the chain; whoever holds them asks `hasAccess` before handing one
/// out. Hashes of documents that can be guessed need a salt. The contract alone makes nobody
/// compliant with a law on health data.
contract __NAME__ is AttestedStatements {
    struct HealthRecord {
        bytes32 dataHash;
        uint256 timestamp;
        /// @dev Whether a registered signer has confirmed the document
        bool attested;
    }

    mapping(address => HealthRecord[]) private healthRecords;
    /// @notice Until when a provider may see the records of a patient
    mapping(address patient => mapping(address provider => uint256)) public accessUntil;
//[encrypted
    /// @notice The key of the documents, encrypted for the provider by the patient
    mapping(address patient => mapping(address provider => bytes)) public wrappedKeys;
//encrypted]
//[accounting

    struct Disclosure {
        address provider;
        uint256 recordId;
        uint256 timestamp;
        string purpose;
    }

    mapping(address patient => Disclosure[]) private disclosures;

    event HealthDataDisclosed(
        address indexed patient, address indexed provider, uint256 indexed recordId, string purpose
    );
//accounting]

    event HealthDataRecorded(address indexed patient, uint256 indexed recordId, bytes32 dataHash);
    event HealthDataAttested(address indexed patient, uint256 indexed recordId);
    event AccessGranted(address indexed patient, address indexed provider, uint256 until);
    event AccessRevoked(address indexed patient, address indexed provider);

__DECLARATION__
    constructor(__PARAMETER__) __INITIALIZER__ {}

    /// @notice Record the hash of a document of the caller
//[encrypted
    /// @dev The hash is that of the encrypted document. The contract cannot see whether it is
    /// encrypted.
//encrypted]
    function recordHealthData(bytes32 dataHash) external returns (uint256 recordId) {
        require(dataHash != bytes32(0), "Invalid data hash");
        recordId = healthRecords[msg.sender].length;
        healthRecords[msg.sender].push(HealthRecord(dataHash, block.timestamp, false));
        emit HealthDataRecorded(msg.sender, recordId, dataHash);
    }

    /// @notice Mark a record as confirmed, with the statement of a registered signer
    function attestHealthData(address patient, uint256 recordId, uint256 deadline, bytes calldata signature) external {
        require(recordId < healthRecords[patient].length, "No such record");
        HealthRecord storage record = healthRecords[patient][recordId];
        require(!record.attested, "Already attested");
__REQUIRE__
        record.attested = true;
        emit HealthDataAttested(patient, recordId);
    }

    /// @notice Let a provider see the records of the caller until a point in time
//[encrypted
    function grantAccess(address provider, uint256 until, bytes calldata wrappedKey) external {
        require(wrappedKey.length > 0, "Key required");
        wrappedKeys[msg.sender][provider] = wrappedKey;
//encrypted]
//[!encrypted
    function grantAccess(address provider, uint256 until) external {
//!encrypted]
        require(provider != address(0), "Invalid provider");
        require(until > block.timestamp, "Already over");
        accessUntil[msg.sender][provider] = until;
        emit AccessGranted(msg.sender, provider, until);
    }

    /// @notice End the access of a provider, who keeps what he has seen
    function revokeAccess(address provider) external {
        accessUntil[msg.sender][provider] = 0;
//[encrypted
        delete wrappedKeys[msg.sender][provider];
//encrypted]
        emit AccessRevoked(msg.sender, provider);
    }

    /// @notice Check if a provider has access
    function hasAccess(address patient, address provider) public view returns (bool) {
        return provider == patient || block.timestamp < accessUntil[patient][provider];
    }

//[accounting
    /// @notice Note that the caller gets a record, and why, before it is handed out
    function requestRecord(address patient, uint256 recordId, string calldata purpose) external {
        require(hasAccess(patient, msg.sender), "No access");
        require(recordId < healthRecords[patient].length, "No such record");
        require(bytes(purpose).length > 0, "Purpose required");
        disclosures[patient].push(Disclosure(msg.sender, recordId, block.timestamp, purpose));
        emit HealthDataDisclosed(patient, msg.sender, recordId, purpose);
    }

    function getDisclosureCount(address patient) external view returns (uint256) {
        return disclosures[patient].length;
    }

    function getDisclosure(address patient, uint256 index) external view returns (Disclosure memory) {
        return disclosures[patient][index];
    }

//accounting]
    function getRecordCount(address patient) external view returns (uint256) {
        return healthRecords[patient].length;
    }

    function getRecord(address patient, uint256 recordId) external view returns (HealthRecord memory) {
        return healthRecords[patient][recordId];
    }
}
