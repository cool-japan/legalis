import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";

/// @title KycAmlCompliance
/// @notice What the officers of an institution have found out about its customers
/// @dev The contract checks no identity and no list itself: it records what an officer states,
/// and others can ask for it. Everything in it is public; put no personal data into a reason.
contract KycAmlCompliance is AccessControl {
    bytes32 public constant KYC_OFFICER_ROLE = keccak256("KYC_OFFICER");
    bytes32 public constant COMPLIANCE_OFFICER_ROLE = keccak256("COMPLIANCE_OFFICER");
//[monitoring
    /// @notice For the contracts that report the transactions of their users
    bytes32 public constant MONITOR_ROLE = keccak256("MONITOR");
//monitoring]

    enum VerificationStatus { Unverified, Pending, Verified, Rejected }
    enum RiskLevel { Low, Medium, High, Prohibited }

    struct KycRecord {
        VerificationStatus status;
        uint8 verificationLevel;
        bool addressVerified;
        bool sourceOfFundsVerified;
        bool pepScreened;
        bool sanctionsScreened;
        RiskLevel riskLevel;
        uint256 verificationDate;
        uint256 expiryDate;
    }

    mapping(address => KycRecord) public kycRecords;

    uint8 public constant MAX_VERIFICATION_LEVEL = 5;
    uint8 public constant REQUIRED_VERIFICATION_LEVEL = __LEVEL__;
    bool public constant addressVerificationRequired = __ADDRESS__;
    bool public constant sourceOfFundsRequired = __FUNDS__;
    bool public constant pepScreeningRequired = __PEP__;
    bool public constant sanctionsScreeningRequired = __SANCTIONS__;
//[monitoring

    struct TransactionMonitoring {
        uint256 day;
        uint256 dailyVolume;
        uint256 month;
        uint256 monthlyVolume;
        uint256 lastTransactionTime;
        uint256 transactionCount;
        bool flagged;
    }

    mapping(address => TransactionMonitoring) public monitoring;

    /// @notice Volume of a user above which it is flagged, per day (UTC), in units of the asset
    uint256 public immutable dailyLimit;
    /// @notice The same per period of 30 days, counted from 1 January 1970
    uint256 public immutable monthlyLimit;
    /// @notice Largest single transaction of a user with a high risk that is not flagged
    uint256 public immutable highRiskLimit;
//monitoring]
//[reports

    /// @notice When a report was recorded, by its digest
    mapping(bytes32 => uint256) public reportedAt;
//reports]

    event KycSubmitted(address indexed user);
    event KycApproved(address indexed user, uint8 verificationLevel);
    event KycRejected(address indexed user, string reason);
//[monitoring
    event TransactionMonitored(address indexed user, uint256 amount);
    event TransactionFlagged(address indexed user, uint256 amount, string reason);
    event FlagCleared(address indexed user);
//monitoring]
//[reports
    event ReportRecorded(bytes32 indexed reportDigest);
//reports]

//[monitoring
    constructor(uint256 dailyVolumeLimit, uint256 monthlyVolumeLimit, uint256 highRiskAmountLimit) {
        require(dailyVolumeLimit > 0 && highRiskAmountLimit > 0, "Invalid limits");
        require(monthlyVolumeLimit >= dailyVolumeLimit, "Invalid limits");
        dailyLimit = dailyVolumeLimit;
        monthlyLimit = monthlyVolumeLimit;
        highRiskLimit = highRiskAmountLimit;
//monitoring]
//[!monitoring
    constructor() {
//!monitoring]
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(KYC_OFFICER_ROLE, msg.sender);
        _grantRole(COMPLIANCE_OFFICER_ROLE, msg.sender);
    }

    /// @notice Asks for a verification. The documents go to the institution, not here
    function submitKyc() external {
        KycRecord storage record = kycRecords[msg.sender];
        require(record.riskLevel != RiskLevel.Prohibited, "Prohibited");
        require(!isKycVerified(msg.sender), "Already verified");
        require(record.status != VerificationStatus.Pending, "Already submitted");
        record.status = VerificationStatus.Pending;
        emit KycSubmitted(msg.sender);
    }

    /// @notice Records that a user who has asked for it is verified, for a year
    function approveKyc(
        address user,
        uint8 verificationLevel,
        bool addressVerified,
        bool sourceOfFundsVerified,
        bool pepCleared,
        bool sanctionsCleared,
        RiskLevel riskLevel
    ) external onlyRole(KYC_OFFICER_ROLE) {
        require(kycRecords[user].status == VerificationStatus.Pending, "Nothing submitted");
        // Only a compliance officer takes a prohibition back, with setRiskLevel.
        require(kycRecords[user].riskLevel != RiskLevel.Prohibited, "Prohibited");
        require(verificationLevel >= REQUIRED_VERIFICATION_LEVEL, "Insufficient verification level");
        require(verificationLevel <= MAX_VERIFICATION_LEVEL, "Invalid verification level");
        require(riskLevel != RiskLevel.Prohibited, "Prohibited");
        require(addressVerified || !addressVerificationRequired, "Address verification required");
        require(
            sourceOfFundsVerified || !sourceOfFundsRequired,
            "Source of funds verification required"
        );
        require(pepCleared || !pepScreeningRequired, "PEP screening required");
        require(sanctionsCleared || !sanctionsScreeningRequired, "Sanctions screening required");

        kycRecords[user] = KycRecord({
            status: VerificationStatus.Verified,
            verificationLevel: verificationLevel,
            addressVerified: addressVerified,
            sourceOfFundsVerified: sourceOfFundsVerified,
            pepScreened: pepCleared,
            sanctionsScreened: sanctionsCleared,
            riskLevel: riskLevel,
            verificationDate: block.timestamp,
            expiryDate: block.timestamp + 365 days
        });
        emit KycApproved(user, verificationLevel);
    }

    /// @notice Refuses a user, or takes a verification back
    function rejectKyc(address user, string calldata reason) external onlyRole(KYC_OFFICER_ROLE) {
        kycRecords[user].status = VerificationStatus.Rejected;
        emit KycRejected(user, reason);
    }

    /// @notice Changes the risk of a user. A prohibited one is not verified
    function setRiskLevel(address user, RiskLevel riskLevel)
        external
        onlyRole(COMPLIANCE_OFFICER_ROLE)
    {
        kycRecords[user].riskLevel = riskLevel;
    }

    /// @notice Check if user is KYC verified
    function isKycVerified(address user) public view returns (bool) {
        KycRecord storage record = kycRecords[user];
        return record.status == VerificationStatus.Verified &&
            record.riskLevel != RiskLevel.Prohibited &&
            record.expiryDate > block.timestamp &&
            record.verificationLevel >= REQUIRED_VERIFICATION_LEVEL;
    }
//[monitoring

    /// @notice Records a transaction of a verified user. The contracts that carry out the
    /// transactions call this, and refuse the transaction when it reverts
    /// @dev Volumes count per calendar day and per period of 30 days, so that a user who never
    /// pauses starts anew with each of them
    /// @return flagged Whether the user is flagged, by this transaction or before
    function monitorTransaction(address user, uint256 amount)
        external
        onlyRole(MONITOR_ROLE)
        returns (bool flagged)
    {
        require(isKycVerified(user), "User not KYC verified");
        TransactionMonitoring storage mon = monitoring[user];
        uint256 day = block.timestamp / 1 days;
        uint256 month = block.timestamp / 30 days;
        if (mon.day != day) {
            mon.day = day;
            mon.dailyVolume = 0;
        }
        if (mon.month != month) {
            mon.month = month;
            mon.monthlyVolume = 0;
        }
        mon.dailyVolume += amount;
        mon.monthlyVolume += amount;
        mon.lastTransactionTime = block.timestamp;
        mon.transactionCount++;
        emit TransactionMonitored(user, amount);

        if (mon.dailyVolume > dailyLimit) _flag(user, amount, "Daily limit exceeded");
        if (mon.monthlyVolume > monthlyLimit) _flag(user, amount, "Monthly limit exceeded");
        if (kycRecords[user].riskLevel == RiskLevel.High && amount > highRiskLimit) {
            _flag(user, amount, "Large transaction of a high-risk user");
        }
        return mon.flagged;
    }

    /// @notice Takes a flag back after a review
    function clearFlag(address user) external onlyRole(COMPLIANCE_OFFICER_ROLE) {
        require(monitoring[user].flagged, "Not flagged");
        monitoring[user].flagged = false;
        emit FlagCleared(user);
    }

    function _flag(address user, uint256 amount, string memory reason) private {
        monitoring[user].flagged = true;
        emit TransactionFlagged(user, amount, reason);
    }
//monitoring]
//[reports

    /// @notice Records that a report of suspicious activity exists since now
    /// @dev This files nothing: the report goes to the authority by its own way. Whom a report
    /// is about must stay secret in many countries, so the contract takes no name and no
    /// address, only a digest. Hash the report with a random salt, or it can be guessed.
    function fileSar(bytes32 reportDigest) external onlyRole(COMPLIANCE_OFFICER_ROLE) {
        require(reportDigest != bytes32(0), "Invalid digest");
        require(reportedAt[reportDigest] == 0, "Already recorded");
        reportedAt[reportDigest] = block.timestamp;
        emit ReportRecorded(reportDigest);
    }
//reports]

    /// @notice Get KYC status
    function getKycStatus(address user) external view returns (
        VerificationStatus status,
        uint8 verificationLevel,
        RiskLevel riskLevel,
        bool expired
    ) {
        KycRecord storage record = kycRecords[user];
        return (
            record.status,
            record.verificationLevel,
            record.riskLevel,
            record.expiryDate <= block.timestamp
        );
    }
}
