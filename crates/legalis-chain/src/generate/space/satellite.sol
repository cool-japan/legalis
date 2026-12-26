__COMMITTEE__/// @title __NAME__
/// @notice Data from satellites, each confirmed by several of them
/// @dev Constellation: __CONSTELLATION__
contract __NAME__ is Committee {
    /// @notice Seconds between two updates of the oracle
    uint256 public constant UPDATE_FREQUENCY = __FREQUENCY__;
    /// @notice Satellites that have to send the same data
    uint256 public constant REDUNDANCY = __REDUNDANCY__;
    /// @notice Whether the time of an observation is that of its arrival less the signal delay
    bool public constant DELAY_COMPENSATION = __COMPENSATION__;
//[custom
    /// @notice Longest delay of a signal, in milliseconds
    uint256 public immutable maxSignalDelay;
//custom]
//[!custom
    /// @notice Longest delay of a signal, in milliseconds
    uint256 public constant maxSignalDelay = __DELAY__;
//!custom]
    uint256 public constant SOURCE_COUNT = __COUNT__;

    struct SatelliteData {
        uint256 source;
        bytes32 dataHash;
        /// @dev When the first satellite observed it
        uint256 timestamp;
        uint256 submittedAt;
        uint256 confirmations;
        bool verified;
    }

    mapping(uint256 => SatelliteData) public data;
    /// @dev Bit i is set when satellite i has confirmed
    mapping(uint256 => uint256) private confirmed;
    uint256 public dataCount;
    /// @dev Number of the verified data with the latest observation of a source, plus 1
    mapping(uint256 => uint256) private latest;

    event DataReceived(uint256 indexed dataId, uint256 indexed source, bytes32 dataHash, address satellite);
    event DataConfirmed(uint256 indexed dataId, address indexed satellite, uint256 confirmations);
    event DataVerified(uint256 indexed dataId, uint256 indexed source, bytes32 dataHash);

//[custom
    /// @param satellites The accounts of the satellites
    /// @param longestDelay Longest delay of their signals, in milliseconds
    constructor(address[] memory satellites, uint256 longestDelay) Committee(satellites) {
        maxSignalDelay = longestDelay;
//custom]
//[!custom
    /// @param satellites The accounts of the satellites
    constructor(address[] memory satellites) Committee(satellites) {
//!custom]
        require(satellites.length >= REDUNDANCY, "Too few satellites");
    }

    /// @notice The name and type of a source, and the seconds between two of its observations
    function getSource(uint256 source)
        public
        pure
        returns (string memory name, string memory dataType, uint256 interval)
    {
__SOURCES__        revert("Unknown source");
    }

    /// @notice Send the hash of new data, and confirm it
    /// @param signalDelay Milliseconds that the signal took
    function submitData(uint256 source, bytes32 dataHash, uint256 signalDelay)
        external
        onlyMember
        returns (uint256 id)
    {
        getSource(source);
        require(dataHash != bytes32(0), "Empty hash");
        require(signalDelay <= maxSignalDelay, "Delay too long");
        id = dataCount++;
        // Rounded up, so that the data do not look newer than they are
        uint256 observedAt = DELAY_COMPENSATION
            ? block.timestamp - (signalDelay + 999) / 1000
            : block.timestamp;
        data[id] = SatelliteData(source, dataHash, observedAt, block.timestamp, 0, false);
        emit DataReceived(id, source, dataHash, msg.sender);
        _confirm(id);
    }

    /// @notice Confirm that this satellite observed the same data
    /// @param dataHash What it observed
    function confirmData(uint256 dataId, bytes32 dataHash) external onlyMember {
        require(dataId < dataCount, "Unknown data");
        require(data[dataId].dataHash == dataHash, "Other data");
        require(!data[dataId].verified, "Already verified");
        require(
            block.timestamp <= data[dataId].submittedAt + validityOf(data[dataId].source), "Too late"
        );
        _confirm(dataId);
    }

    function isDataVerified(uint256 dataId) external view returns (bool) {
        return data[dataId].verified;
    }

    /// @notice Seconds for which data of a source are current: until the next observation is in
    /// the oracle
    function validityOf(uint256 source) public pure returns (uint256) {
        (, , uint256 interval) = getSource(source);
        return interval + UPDATE_FREQUENCY;
    }

    /// @notice The newest verified data of a source
    /// @return dataHash The hash of the data
    /// @return timestamp When they were observed
    /// @return current Whether they are not older than `validityOf`
    function latestData(uint256 source)
        external
        view
        returns (bytes32 dataHash, uint256 timestamp, bool current)
    {
        uint256 validity = validityOf(source);
        require(latest[source] != 0, "No data");
        SatelliteData storage newest = data[latest[source] - 1];
        return (newest.dataHash, newest.timestamp, block.timestamp <= newest.timestamp + validity);
    }

    function _confirm(uint256 dataId) private {
        confirmed[dataId] = _confirmedBy(confirmed[dataId], msg.sender);
        SatelliteData storage entry = data[dataId];
        entry.confirmations++;
        emit DataConfirmed(dataId, msg.sender, entry.confirmations);
        if (entry.confirmations >= REDUNDANCY) {
            entry.verified = true;
            uint256 before = latest[entry.source];
            if (before == 0 || data[before - 1].timestamp <= entry.timestamp) {
                latest[entry.source] = dataId + 1;
            }
            emit DataVerified(dataId, entry.source, entry.dataHash);
        }
    }
}
