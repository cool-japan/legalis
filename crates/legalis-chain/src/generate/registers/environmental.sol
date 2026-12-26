/// @title __NAME__
/// @notice Environmental figures that the reporters of the admin enter
/// @dev Trusts: the reporters with the figures. The limits are fixed at the deployment.
contract __NAME__ {
    enum Metric { __METRICS__ }
//[compliance
    enum Status { Unknown, Compliant, Violation }
//compliance]

    struct MetricData {
        uint256 timestamp;
        uint256 value;
        address reporter;
    }

    /// @notice Longest time between two reports of a metric, in seconds
    uint256 public constant REPORTING_INTERVAL = __INTERVAL__;
    address public immutable admin;
    mapping(address => bool) public isReporter;
    mapping(Metric => MetricData[]) private data;
//[limits
    /// @notice The limit of each metric: the most that is allowed__LEAST__
    mapping(Metric => uint256) public complianceThresholds;
//limits]
//[alerts
    mapping(Metric => bool) public inViolation;
//alerts]

    event ReporterSet(address indexed reporter, bool allowed);
    event MetricRecorded(Metric indexed metric, address indexed reporter, uint256 value);
//[alerts
    event ComplianceViolation(Metric indexed metric, uint256 value, uint256 threshold);
    event ComplianceRestored(Metric indexed metric);
//alerts]

//[limits
    /// @param limits The limit of each metric, in the order of `Metric`
    constructor(uint256[__COUNT__] memory limits) {
        admin = msg.sender;
        for (uint256 i = 0; i < limits.length; i++) {
            complianceThresholds[Metric(i)] = limits[i];
        }
    }
//limits]
//[!limits
    constructor() {
        admin = msg.sender;
    }
//!limits]

    /// @notice Let an account report, or stop it
    function setReporter(address reporter, bool allowed) external {
        require(msg.sender == admin, "Not authorized");
        isReporter[reporter] = allowed;
        emit ReporterSet(reporter, allowed);
    }

    /// @notice Record a figure
    function recordMetric(Metric metric, uint256 value) external {
        require(isReporter[msg.sender], "Not a reporter");
        data[metric].push(MetricData(block.timestamp, value, msg.sender));
        emit MetricRecorded(metric, msg.sender, value);
//[alerts
        bool violation = !_within(metric, value);
        if (violation) {
            emit ComplianceViolation(metric, value, complianceThresholds[metric]);
        } else if (inViolation[metric]) {
            emit ComplianceRestored(metric);
        }
        inViolation[metric] = violation;
//alerts]
    }

    function getReportCount(Metric metric) external view returns (uint256) {
        return data[metric].length;
    }

    function getReport(Metric metric, uint256 index) external view returns (MetricData memory) {
        return data[metric][index];
    }

    /// @notice Whether the last report of a metric is missing or older than the interval
    function isOverdue(Metric metric) public view returns (bool) {
        uint256 count = data[metric].length;
        return count == 0 || block.timestamp - data[metric][count - 1].timestamp > REPORTING_INTERVAL;
    }
//[compliance

    /// @notice What the last report says; unknown when it is overdue
    function statusOf(Metric metric) public view returns (Status) {
        if (isOverdue(metric)) return Status.Unknown;
        uint256 value = data[metric][data[metric].length - 1].value;
        return _within(metric, value) ? Status.Compliant : Status.Violation;
    }

    /// @notice Whether there is a current report of a metric within its limit
    function isCompliant(Metric metric) external view returns (bool) {
        return statusOf(metric) == Status.Compliant;
    }
//compliance]
//[limits

    function _within(Metric metric, uint256 value) private view returns (bool) {
//[least
        if (metric == Metric.BiodiversityIndex) return value >= complianceThresholds[metric];
//least]
        return value <= complianceThresholds[metric];
    }
//limits]
}
