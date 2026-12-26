/// @title __NAME__
/// @notice Register of data sets with anonymized genetic data, by the hash of each set
/// @dev The contract holds nothing about single persons and no accounts of them. The custodian
/// anonymizes the data before the set is entered, and answers for it: the contract can check
/// neither this nor the number of persons that he states.
contract __NAME__ {
    struct DataSet {
        bytes32 dataHash;
        uint256 persons;
        uint256 createdAt;
        uint256 scheduledDeletion;
    }

    uint256 public constant RETENTION_PERIOD = __RETENTION__ days;
    /// @notice Fewest persons in a set
    uint256 public constant MIN_PERSONS = 10;
    address public immutable custodian;
    mapping(uint256 => DataSet) public dataSets;
    uint256 public dataSetCount;
//[audit

    struct AccessLog {
        address accessor;
        uint256 timestamp;
        string purpose;
    }

    mapping(uint256 dataSetId => AccessLog[]) private accessLogs;

    event DataAccessed(uint256 indexed dataSetId, address indexed accessor, string purpose);
//audit]

    event DataSetStored(uint256 indexed dataSetId, bytes32 dataHash, uint256 persons);
    event DataSetDeleted(uint256 indexed dataSetId);

    constructor() {
        custodian = msg.sender;
    }

    /// @notice Enter a data set
    function storeDataSet(bytes32 dataHash, uint256 persons) external returns (uint256 dataSetId) {
        require(msg.sender == custodian, "Not the custodian");
        require(dataHash != bytes32(0), "Invalid data hash");
        require(persons >= MIN_PERSONS, "Too few persons");
        dataSetId = dataSetCount++;
        dataSets[dataSetId] = DataSet(dataHash, persons, block.timestamp, block.timestamp + RETENTION_PERIOD);
        emit DataSetStored(dataSetId, dataHash, persons);
    }

    /// @notice Delete a data set: the custodian at any time, anybody after the retention period
    function deleteDataSet(uint256 dataSetId) external {
        DataSet storage dataSet = dataSets[dataSetId];
        require(dataSet.dataHash != bytes32(0), "No such data set");
        require(
            msg.sender == custodian || block.timestamp >= dataSet.scheduledDeletion, "Not the custodian"
        );
        delete dataSets[dataSetId];
        emit DataSetDeleted(dataSetId);
    }
//[audit

    /// @notice Note to whom the custodian hands out a data set, and why
    function logDataAccess(uint256 dataSetId, address accessor, string calldata purpose) external {
        require(msg.sender == custodian, "Not the custodian");
        require(dataSets[dataSetId].dataHash != bytes32(0), "No such data set");
        require(bytes(purpose).length > 0, "Purpose required");
        accessLogs[dataSetId].push(AccessLog(accessor, block.timestamp, purpose));
        emit DataAccessed(dataSetId, accessor, purpose);
    }

    function getAccessLogCount(uint256 dataSetId) external view returns (uint256) {
        return accessLogs[dataSetId].length;
    }

    function getAccessLog(uint256 dataSetId, uint256 index) external view returns (AccessLog memory) {
        return accessLogs[dataSetId][index];
    }
//audit]
}
