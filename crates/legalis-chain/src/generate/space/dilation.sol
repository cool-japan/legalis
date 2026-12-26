/// @title __NAME__
/// @notice Agreements whose time runs on a clock that is not the clock of the chain
/// @dev Reference frame: __FRAME_NOTE__
contract __NAME__ {
    string public referenceFrame = "__FRAME__";
    /// @notice Seconds of the local clock per second of the reference, with 18 decimals
    uint256 public constant CLOCK_RATE = __RATE__;
    /// @notice Reference seconds after which the local clock has to be compared again
    uint256 public constant SYNC_INTERVAL = __INTERVAL__;
    /// @notice Most seconds between the local clock and the calculated one
    uint256 public constant DRIFT_TOLERANCE = __DRIFT__;

    struct Agreement {
        address party;
        uint256 referenceStart;
        uint256 localStart;
        /// @dev Last second of the local clock
        uint256 validUntil;
        bool active;
    }

    /// @notice Who reads the local clock
    address public immutable timekeeper;
    address public immutable owner;
    /// @notice Reference time of the last comparison, and the local time then
    uint256 public lastSync;
    uint256 public localAtSync;
    mapping(uint256 => Agreement) public agreements;
    uint256 public agreementCount;

    event AgreementCreated(uint256 indexed id, address indexed party, uint256 duration, uint256 validUntil);
    event AgreementEnded(uint256 indexed id);
    event TimeSynchronized(uint256 referenceTime, uint256 localTime, int256 drift);
    event ClockCorrected(uint256 referenceTime, uint256 localTime, int256 drift);

    /// @param clockReader Who reads the local clock
    /// @param localNow Seconds that the local clock shows now
    constructor(address clockReader, uint256 localNow) {
        require(clockReader != address(0), "Timekeeper required");
        owner = msg.sender;
        timekeeper = clockReader;
        lastSync = block.timestamp;
        localAtSync = localNow;
        emit TimeSynchronized(block.timestamp, localNow, 0);
    }

    /// @notice Seconds that the local clock shows now, calculated from the last comparison
    function localTime() public view returns (uint256) {
        return localAtSync + (block.timestamp - lastSync) * CLOCK_RATE / 1e18;
    }

    /// @notice First reference second in which the local clock has passed `local`
    function referenceTimeOf(uint256 local) public view returns (uint256) {
        if (local <= localAtSync) return lastSync;
        return lastSync + ((local - localAtSync) * 1e18 + CLOCK_RATE - 1) / CLOCK_RATE;
    }

    /// @notice Whether the clocks were compared within the last `SYNC_INTERVAL` seconds
    function isSynchronized() public view returns (bool) {
        return block.timestamp <= lastSync + SYNC_INTERVAL;
    }

    /// @notice Compare the local clock with the calculated one, and go on from there
    /// @param measured Seconds that the local clock shows
    function synchronize(uint256 measured) external {
        require(msg.sender == timekeeper, "Only the timekeeper");
        int256 drift = int256(measured) - int256(localTime());
        uint256 size = drift < 0 ? uint256(-drift) : uint256(drift);
        require(size <= DRIFT_TOLERANCE, "Drift above the tolerance");
        _set(measured);
        emit TimeSynchronized(block.timestamp, measured, drift);
    }

    /// @notice Set the clock after a drift above the tolerance
    function correctClock(uint256 measured) external {
        require(msg.sender == owner, "Not authorized");
        int256 drift = int256(measured) - int256(localTime());
        _set(measured);
        emit ClockCorrected(block.timestamp, measured, drift);
    }

    /// @notice Make an agreement for a number of seconds of the local clock
    function createAgreement(uint256 duration) external returns (uint256) {
        require(isSynchronized(), "Clock not synchronized");
        require(duration > 0 && duration <= type(uint64).max, "Invalid duration");
        uint256 id = agreementCount++;
        uint256 localNow = localTime();
        agreements[id] = Agreement(msg.sender, block.timestamp, localNow, localNow + duration, true);
        emit AgreementCreated(id, msg.sender, duration, localNow + duration);
        return id;
    }

    /// @notice End an agreement before its time
    function endAgreement(uint256 id) external {
        require(agreements[id].party == msg.sender, "Not your agreement");
        require(isAgreementValid(id), "Not valid");
        agreements[id].active = false;
        emit AgreementEnded(id);
    }

    /// @notice Whether an agreement is valid by the local clock
    function isAgreementValid(uint256 id) public view returns (bool) {
        return agreements[id].active && localTime() <= agreements[id].validUntil;
    }

    function _set(uint256 measured) private {
        require(measured >= localAtSync, "The clock does not go back");
        require(measured <= type(uint128).max, "Invalid time");
        localAtSync = measured;
        lastSync = block.timestamp;
    }
}
