//[validated
__ATTESTED__
//validated]
/// @title __NAME__
/// @notice Readings of sensors (__KIND__), sent by the sensors that the admin has authorized
//[validated
/// @dev A reading counts once a registered signer has confirmed it with an EIP-712 statement
//validated]
contract __NAME__ __BASE__{
    struct SensorReading {
        uint256 timestamp;
        int256 value;
        address sensor;
//[validated
        bool validated;
//validated]
    }

    /// @notice Readings above it raise an alert; in the unit of the sensors
    int256 public constant ALERT_THRESHOLD = __THRESHOLD__;
    address public immutable admin;
    SensorReading[] public readings;
    mapping(address => bool) public authorizedSensors;
    /// @notice Number of the latest reading that counts, plus 1
    uint256 private latest;
//[live
    /// @notice When a sensor sent its last reading
    mapping(address => uint256) public lastSeen;
//live]

    event ReadingRecorded(uint256 indexed readingId, address indexed sensor, int256 value);
    event AlertTriggered(uint256 indexed readingId, int256 value);
    event SensorSet(address indexed sensor, bool authorized);
//[validated
    event ReadingValidated(uint256 indexed readingId);
//validated]

__DECLARATION__
    constructor(__PARAMETER__) __INITIALIZER__{
        admin = msg.sender;
    }

    /// @notice Authorize a sensor, or stop it
    function setSensor(address sensor, bool authorized) external {
        require(msg.sender == admin, "Not authorized");
        authorizedSensors[sensor] = authorized;
        emit SensorSet(sensor, authorized);
    }

    /// @notice Record a reading of the calling sensor
    function recordReading(int256 value) external returns (uint256 readingId) {
        require(authorizedSensors[msg.sender], "Sensor not authorized");
        readingId = readings.length;
//[validated
        readings.push(SensorReading(block.timestamp, value, msg.sender, false));
//validated]
//[!validated
        readings.push(SensorReading(block.timestamp, value, msg.sender));
//!validated]
//[live
        lastSeen[msg.sender] = block.timestamp;
//live]
        emit ReadingRecorded(readingId, msg.sender, value);
//[!validated
        _count(readingId, value);
//!validated]
    }

//[validated
    /// @notice Confirm a reading with the statement of a registered signer
    function validateReading(uint256 readingId, uint256 deadline, bytes calldata signature) external {
        require(readingId < readings.length, "No such reading");
        SensorReading storage reading = readings[readingId];
        require(!reading.validated, "Already validated");
__REQUIRE__
        reading.validated = true;
        emit ReadingValidated(readingId);
        _count(readingId, reading.value);
    }

//validated]
//[live
    /// @notice Whether a sensor is authorized and sent a reading in the last `maxAge` seconds
    function isLive(address sensor, uint256 maxAge) external view returns (bool) {
        return authorizedSensors[sensor] && lastSeen[sensor] != 0
            && block.timestamp - lastSeen[sensor] <= maxAge;
    }

//live]
    function getReadingCount() external view returns (uint256) {
        return readings.length;
    }

    /// @notice Time and value of the latest reading that counts
    function getLatestReading() external view returns (uint256, int256) {
        require(latest > 0, "No readings");
        SensorReading memory reading = readings[latest - 1];
        return (reading.timestamp, reading.value);
    }

    function _count(uint256 readingId, int256 value) private {
        if (readingId >= latest) latest = readingId + 1;
        if (value > ALERT_THRESHOLD) emit AlertTriggered(readingId, value);
    }
}
