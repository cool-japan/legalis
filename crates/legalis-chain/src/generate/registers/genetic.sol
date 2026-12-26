//[zk
__PROOF__
//zk]
/// @title __NAME__
/// @notice Register of genetic records (__LEVEL__), by the hash of each file
//[custodian
/// @dev The custodian enters records under pseudonyms, which are random or salted hashes, and
/// keeps apart from the chain who is behind them: whoever has that list can tell, so that the
/// data are pseudonymous, not anonymous.
//custodian]
//[!custodian
/// @dev Each person enters the own records, so that everybody sees that an account has some.
//!custodian]
//[zk
/// What a record says about a statement is shown by a zero-knowledge proof, not by the file.
//zk]
/// A deleted record is gone from the state of the contract, not from the history of the chain:
/// hashes of data that can be guessed need a salt, which is deleted with the file.
contract __NAME__ {
    struct GeneticRecord {
        bytes32 dataHash;
        uint256 createdAt;
        uint256 scheduledDeletion;
    }

    uint256 public constant RETENTION_PERIOD = __RETENTION__ days;
    uint256 public constant MAX_RECORDS = 50;
    mapping(__KEY__ => GeneticRecord[]) private records;
    /// @notice Until when an account may get the files
    mapping(__KEY__ => mapping(address accessor => uint256)) public accessUntil;
//[custodian
    address public immutable custodian;
//custodian]
//[consent

    struct Consent {
        bool dataCollection;
        bool dataSharing;
        bool research;
        uint256 grantedAt;
        uint256 expiresAt;
//[custodian
        /// @dev Hash of the signed form
        bytes32 form;
//custodian]
    }

    mapping(__KEY__ => Consent) public consents;

    event ConsentGranted(__KEY__ indexed subject, uint256 expiresAt);
    event ConsentRevoked(__KEY__ indexed subject);
//consent]
//[audit

    struct AccessLog {
        address accessor;
        bytes32 dataHash;
        uint256 timestamp;
        string purpose;
    }

    mapping(__KEY__ => AccessLog[]) private accessLogs;

    event DataAccessed(__KEY__ indexed subject, address indexed accessor, bytes32 dataHash, string purpose);
//audit]
//[zk

    /// @notice Verifier of the circuit that proves statements about a record
    __INTERFACE__ public immutable statementVerifier;
    /// @notice Statements that were proved about a record
    mapping(bytes32 dataHash => mapping(uint256 statement => bool)) public proved;

    event StatementProved(address indexed subject, bytes32 indexed dataHash, uint256 indexed statement);
//zk]

    event GeneticDataStored(__KEY__ indexed subject, bytes32 dataHash);
    event DataDeleted(__KEY__ indexed subject, uint256 recordCount);
    event AccessSet(__KEY__ indexed subject, address indexed accessor, uint256 until);
//[custodian

    modifier onlyCustodian() {
        require(msg.sender == custodian, "Not the custodian");
        _;
    }

    constructor() {
        custodian = msg.sender;
    }
//custodian]
//[zk

    constructor(address verifier) {
        require(verifier.code.length > 0, "Verifier required");
        statementVerifier = __INTERFACE__(verifier);
    }
//zk]

//[consent
    /// @notice __WHO__ consent, for the retention period
//[custodian
    function grantConsent(bytes32 subject, bytes32 form, bool dataCollection, bool dataSharing, bool research)
        external
        onlyCustodian
    {
        require(form != bytes32(0), "Signed form required");
        uint256 expiresAt = block.timestamp + RETENTION_PERIOD;
        consents[subject] = Consent(dataCollection, dataSharing, research, block.timestamp, expiresAt, form);
        emit ConsentGranted(subject, expiresAt);
    }
//custodian]
//[!custodian
    function grantConsent(bool dataCollection, bool dataSharing, bool research) external {
        uint256 expiresAt = block.timestamp + RETENTION_PERIOD;
        consents[msg.sender] = Consent(dataCollection, dataSharing, research, block.timestamp, expiresAt);
        emit ConsentGranted(msg.sender, expiresAt);
    }
//!custodian]

    /// @notice Take the consent back. It ends all access; the records stay until they are deleted.
    function revokeConsent(__FIRST__) external __GATE__{
        delete consents[__SUBJECT__];
        emit ConsentRevoked(__SUBJECT__);
    }

//consent]
    /// @notice Store the hash of a file
    function storeGeneticData(__MORE__bytes32 dataHash) external __GATE__{
//[consent
        require(consents[__SUBJECT__].dataCollection, "No consent for data collection");
        require(block.timestamp < consents[__SUBJECT__].expiresAt, "Consent expired");
//consent]
        require(dataHash != bytes32(0), "Invalid data hash");
        require(records[__SUBJECT__].length < MAX_RECORDS, "Too many records");
        records[__SUBJECT__].push(GeneticRecord(dataHash, block.timestamp, block.timestamp + RETENTION_PERIOD));
        emit GeneticDataStored(__SUBJECT__, dataHash);
    }

    /// @notice Delete a record before its time. The last one takes its number.
    function deleteRecord(__MORE__uint256 index) external __GATE__{
        require(index < records[__SUBJECT__].length, "No such record");
        _remove(__SUBJECT__, index);
        emit DataDeleted(__SUBJECT__, 1);
    }

    /// @notice Delete the records whose retention period is over. Anybody may do it.
    function deleteExpiredData(__KEY__ subject) external returns (uint256 count) {
        uint256 i = records[subject].length;
        while (i > 0) {
            i--;
            if (block.timestamp >= records[subject][i].scheduledDeletion) {
                _remove(subject, i);
                count++;
            }
        }
        emit DataDeleted(subject, count);
    }

    /// @notice Let an account get the files until a point in time, or no longer with 0
    function setAccess(__MORE__address accessor, uint256 until) external __GATE__{
//[consent
        require(until == 0 || consents[__SUBJECT__].dataSharing, "No consent for data sharing");
//consent]
        accessUntil[__SUBJECT__][accessor] = until;
        emit AccessSet(__SUBJECT__, accessor, until);
    }

    /// @notice Whether an account may get the files now
    function mayAccess(__KEY__ subject, address accessor) public view returns (bool) {
//[consent
        if (!consents[subject].dataSharing || block.timestamp >= consents[subject].expiresAt) return false;
//consent]
        return block.timestamp < accessUntil[subject][accessor];
    }

//[audit
    /// @notice Note that the caller gets a file, and why, before it is handed out
    function accessData(__KEY__ subject, uint256 index, string calldata purpose) external returns (bytes32 dataHash) {
        require(mayAccess(subject, msg.sender), "No access");
        require(index < records[subject].length, "No such record");
        require(bytes(purpose).length > 0, "Purpose required");
        dataHash = records[subject][index].dataHash;
        accessLogs[subject].push(AccessLog(msg.sender, dataHash, block.timestamp, purpose));
        emit DataAccessed(subject, msg.sender, dataHash, purpose);
    }

    function getAccessLogCount(__KEY__ subject) external view returns (uint256) {
        return accessLogs[subject].length;
    }

    function getAccessLog(__KEY__ subject, uint256 index) external view returns (AccessLog memory) {
        return accessLogs[subject][index];
    }

//audit]
//[zk
    /// @notice Prove a statement about a record of the caller without showing the file
    /// @dev Public inputs: the two halves of the hash, the account, and the number of the
    /// statement, whose meaning the circuit defines
    function proveStatement(uint256 index, uint256 statement, bytes calldata proof) external {
        require(index < records[msg.sender].length, "No such record");
        bytes32 dataHash = records[msg.sender][index].dataHash;
__INPUTS__
        require(_verify(statementVerifier, proof, inputs), "Invalid proof");
        proved[dataHash][statement] = true;
        emit StatementProved(msg.sender, dataHash, statement);
    }

__VERIFY__
//zk]
    function getRecordCount(__KEY__ subject) external view returns (uint256) {
        return records[subject].length;
    }

    function getRecord(__KEY__ subject, uint256 index) external view returns (GeneticRecord memory) {
        return records[subject][index];
    }

    function _remove(__KEY__ subject, uint256 index) private {
        GeneticRecord[] storage list = records[subject];
        list[index] = list[list.length - 1];
        list.pop();
    }
}
