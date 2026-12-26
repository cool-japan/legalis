import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";

//[remediate
/// @notice Brings an account back into line with a rule
interface IRemediator {
    function remediate(uint256 ruleIndex, address account) external;
}

//remediate]
__BASE__/// @title __NAME__
/// @notice An agent that checks accounts by rules and acts on violations
/// @dev A rule is violated while its condition holds. Anybody can have the accounts checked and
/// due violations enforced: what happens follows from the rules. Other contracts honour the
/// outcome when they call `checkTransaction` before they act for an account
contract __NAME__ is AccessControl, Pausable__INHERITS__ {
    bytes32 public constant OPERATOR_ROLE = keccak256("OPERATOR_ROLE");
//[escalate
    bytes32 public constant ESCALATION_ROLE = keccak256("ESCALATION_ROLE");
//escalate]

    enum EnforcementAction { Freeze, Revert, Penalty, Notify, Escalate, Remediate }
    enum EnforcementSeverity { Critical, High, Medium, Low }
    enum ViolationStatus { Logged, GracePeriod, Enforced, Resolved, Escalated }

    struct Violation {
        uint256 ruleIndex;
        address violator;
        uint256 detectedAt;
        uint256 gracePeriodEnd;
        ViolationStatus status;
        /// @dev Of what an operator recorded, 0 for what the agent found
        bytes32 evidenceHash;
    }

    string public agentId = "__AGENT__";
    uint256 public constant RULE_COUNT = __COUNT__;
    /// @notice Blocks between two checks of all accounts
    uint256 public constant MONITORING_INTERVAL = __INTERVAL__;
    /// @notice Severity from which on violations are enforced without an operator. Critical is
    /// 100, High 75, Medium 50; Low is only logged
    uint256 public constant EXECUTION_THRESHOLD = __THRESHOLD__;
    /// @notice Seconds to end a violation before it is enforced; none for critical ones
    uint256 public constant GRACE_PERIOD = __GRACE__;
    /// @notice Accounts that one call of `executeMonitoring` checks
    uint256 public constant ACCOUNTS_PER_CALL = 20;

    address[] public accounts;
    /// @dev Position in `accounts` plus 1
    mapping(address => uint256) private position;
    /// @notice Next account to check in the current round, 0 between rounds
    uint256 public cursor;
    /// @notice Block in which the last round began
    uint256 public lastMonitoring;

    Violation[] public violations;
    /// @dev Number of the unresolved violation of a rule by an account, plus 1
    mapping(uint256 => mapping(address => uint256)) private unresolved;
    mapping(address => uint256) public violationCount;
    mapping(address => bool) public frozen;
    /// @notice Violations that are not decided yet
    mapping(address => uint256) public pending;
    /// @notice Rules that are switched off
    mapping(uint256 => bool) public inactive;
//[revert
    /// @notice Enforced violations that block the transactions of an account
    mapping(address => uint256) public blocks;
//revert]
//[parameters
    /// @notice Limits in the conditions, by the hash of their name
    mapping(bytes32 => uint256) public parameters;
    mapping(bytes32 => bool) public isParameterSet;
//parameters]
//[metrics
    /// @notice Blocks after which a metric is too old
    uint256 public constant METRIC_BLOCKS = 2 * MONITORING_INTERVAL;

    struct Metric {
        uint256 value;
        uint256 reportedIn;
    }

    /// @notice What signers reported, by the hash of the name of the metric
    mapping(bytes32 => mapping(address => Metric)) public metrics;
//metrics]
//[penalty
    /// @notice Wei to pay for a violation of a rule
    mapping(uint256 => uint256) public penaltyOf;
    mapping(address => uint256) public deposits;
    /// @notice Penalties that no deposit covered
    mapping(address => uint256) public debts;
    uint256 public collectable;
//penalty]
//[remediate
    IRemediator public remediator;
//remediate]

    event AccountTracked(address indexed account, bool tracked);
    event RuleActiveSet(uint256 indexed ruleIndex, bool active);
    event RuleViolationDetected(
        uint256 indexed violationId,
        address indexed violator,
        uint256 ruleIndex,
        EnforcementSeverity severity
    );
    event GracePeriodGranted(uint256 indexed violationId, uint256 gracePeriodEnd);
    event EnforcementExecuted(uint256 indexed violationId, EnforcementAction action, uint256 timestamp);
    event ViolationResolved(uint256 indexed violationId);
    event AccountFrozen(address indexed account, uint256 timestamp);
    event AccountUnfrozen(address indexed account, uint256 timestamp);
    /// @dev `notEvaluated` counts the rules that lacked a metric or a parameter
    event MonitoringExecuted(uint256 timestamp, uint256 violationsFound, uint256 notEvaluated);
//[notify
    event Notified(address indexed recipient, uint256 indexed violationId);
//notify]
//[escalate
    event ViolationEscalated(uint256 indexed violationId, address indexed escalatedBy);
    event EscalationDecided(uint256 indexed violationId, address indexed decidedBy, bool upheld);
//escalate]
//[parameters
    event ParameterSet(string name, uint256 value);
//parameters]
//[metrics
    event MetricReported(address indexed account, string metric, uint256 value);
//metrics]
//[penalty
    event PenaltySet(uint256 indexed ruleIndex, uint256 amount);
    event PenaltyCharged(address indexed account, uint256 amount);
//penalty]
//[remediate
    event RemediatorSet(address remediator);
//remediate]

    constructor(__PARAMETERS__) __INITIALIZER__{
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(OPERATOR_ROLE, msg.sender);
//[escalate
        _grantRole(ESCALATION_ROLE, msg.sender);
//escalate]
        lastMonitoring = block.number;
    }

    /// @notice Check an account from now on
    function trackAccount(address account) external onlyRole(OPERATOR_ROLE) {
        require(account != address(0) && position[account] == 0, "Invalid account");
        accounts.push(account);
        position[account] = accounts.length;
        emit AccountTracked(account, true);
    }

    /// @notice Do not check an account any more
    function untrackAccount(address account) external onlyRole(OPERATOR_ROLE) {
        // The last account takes its place, and a running round could miss that one.
        require(cursor == 0, "Round running");
        uint256 at = position[account];
        require(at != 0, "Not tracked");
        address last = accounts[accounts.length - 1];
        accounts[at - 1] = last;
        position[last] = at;
        delete position[account];
        accounts.pop();
        emit AccountTracked(account, false);
    }

    function accountCount() external view returns (uint256) {
        return accounts.length;
    }

    /// @notice Switch a rule off, or on again
    function setRuleActive(uint256 ruleIndex, bool active) external onlyRole(OPERATOR_ROLE) {
        require(ruleIndex < RULE_COUNT, "Invalid rule index");
        inactive[ruleIndex] = !active;
        emit RuleActiveSet(ruleIndex, active);
    }

//[parameters
    /// @notice Set a limit that the conditions name
    function setParameter(string calldata name, uint256 value) external onlyRole(DEFAULT_ADMIN_ROLE) {
        bytes32 key = keccak256(bytes(name));
        require(__IS_PARAMETER__, "Unknown parameter");
        parameters[key] = value;
        isParameterSet[key] = true;
        emit ParameterSet(name, value);
    }

//parameters]
//[metrics
__DECLARATION__
    /// @notice Report a metric of an account. Anybody can hand it in, a signer has to sign it
    function reportMetric(
        address account,
        string calldata metric,
        uint256 value,
        uint256 deadline,
        bytes calldata signature
    ) external {
__REQUIRE__        bytes32 key = keccak256(bytes(metric));
        require(__IS_METRIC__, "Unknown metric");
        metrics[key][account] = Metric(value, block.number);
        emit MetricReported(account, metric, value);
    }

//metrics]
    /// @notice Whether an account violates a rule now
    /// @return known Whether everything that the condition needs is there
    /// @return violated Whether the condition holds
    function evaluate(uint256 ruleIndex, address account) public view returns (bool known, bool violated) {
__EVALUATE__        revert("Invalid rule index");
    }

    /// @notice Check the tracked accounts, `ACCOUNTS_PER_CALL` per call until the round is over
    /// @dev Anybody may call it. Who does not violate a rule any more is let off
    function executeMonitoring() external whenNotPaused {
        if (cursor == 0) {
            require(block.number >= lastMonitoring + MONITORING_INTERVAL, "Monitoring interval not elapsed");
            lastMonitoring = block.number;
        }
        uint256 end = cursor + ACCOUNTS_PER_CALL;
        if (end > accounts.length) {
            end = accounts.length;
        }
        uint256 found = 0;
        uint256 notEvaluated = 0;
        for (uint256 i = cursor; i < end; i++) {
            for (uint256 rule = 0; rule < RULE_COUNT; rule++) {
                if (inactive[rule]) continue;
                address account = accounts[i];
                (bool known, bool violated) = evaluate(rule, account);
                uint256 open = unresolved[rule][account];
                if (!known) {
                    notEvaluated++;
                } else if (violated && open == 0) {
                    _detected(rule, account, bytes32(0));
                    found++;
                } else if (!violated && open != 0) {
                    _complied(open - 1);
                }
            }
        }
        cursor = end == accounts.length ? 0 : end;
        emit MonitoringExecuted(block.timestamp, found, notEvaluated);
    }

    /// @notice Record a violation that was found off-chain
    /// @param evidenceHash Hash of the evidence
    function recordViolation(uint256 ruleIndex, address violator, bytes32 evidenceHash)
        external
        onlyRole(OPERATOR_ROLE)
    {
        require(ruleIndex < RULE_COUNT, "Invalid rule index");
        require(!inactive[ruleIndex], "Rule not active");
        require(violator != address(0) && evidenceHash != bytes32(0), "Evidence required");
        require(unresolved[ruleIndex][violator] == 0, "Already recorded");
        _detected(ruleIndex, violator, evidenceHash);
    }

    /// @notice Enforce a violation whose grace period is over
    /// @dev Anybody may, from `EXECUTION_THRESHOLD` on; otherwise an operator. Who has come back
    /// into line is let off
    function executeEnforcement(uint256 violationId) external whenNotPaused {
        require(violationId < violations.length, "Invalid violation");
        Violation storage violation = violations[violationId];
        require(violation.status == ViolationStatus.GracePeriod, "Invalid status");
        require(block.timestamp >= violation.gracePeriodEnd, "Grace period not expired");
        require(
            _score(severityOf(violation.ruleIndex)) >= EXECUTION_THRESHOLD
                || hasRole(OPERATOR_ROLE, msg.sender),
            "Below the execution threshold"
        );
        if (violation.evidenceHash == bytes32(0)) {
            (bool known, bool violated) = evaluate(violation.ruleIndex, violation.violator);
            require(known, "Metric or parameter missing");
            if (!violated) {
                _setStatus(violationId, ViolationStatus.Resolved);
                return;
            }
        }
        _enforce(violationId);
    }

//[escalate
    /// @notice Leave a violation to a person
    function escalateViolation(uint256 violationId) external onlyRole(ESCALATION_ROLE) {
        require(violationId < violations.length, "Invalid violation");
        require(violations[violationId].status == ViolationStatus.GracePeriod, "Invalid status");
        _setStatus(violationId, ViolationStatus.Escalated);
        emit ViolationEscalated(violationId, msg.sender);
    }

    /// @notice Decide a violation that was escalated
    /// @param upheld Whether it is enforced: as its rule says, or by freezing the account when
    /// the rule says no more than to escalate
    function decideEscalation(uint256 violationId, bool upheld) external onlyRole(ESCALATION_ROLE) {
        require(violationId < violations.length, "Invalid violation");
        Violation storage violation = violations[violationId];
        require(violation.status == ViolationStatus.Escalated, "Invalid status");
        emit EscalationDecided(violationId, msg.sender, upheld);
        if (!upheld) {
            _setStatus(violationId, ViolationStatus.Resolved);
        } else if (actionOf(violation.ruleIndex) == EnforcementAction.Escalate) {
            _setStatus(violationId, ViolationStatus.Enforced);
            _freeze(violation.violator);
        } else {
            _enforce(violationId);
        }
    }

//escalate]
    /// @notice Settle a violation, whatever its status. An account that was frozen stays so
    function resolveViolation(uint256 violationId) external onlyRole(OPERATOR_ROLE) {
        require(violationId < violations.length, "Invalid violation");
        require(violations[violationId].status != ViolationStatus.Resolved, "Already resolved");
        _setStatus(violationId, ViolationStatus.Resolved);
    }

    function freezeAccount(address account) external onlyRole(OPERATOR_ROLE) {
        _freeze(account);
    }

    function unfreezeAccount(address account) external onlyRole(OPERATOR_ROLE) {
        frozen[account] = false;
        emit AccountUnfrozen(account, block.timestamp);
    }

    /// @notice Reverts when an account may not act
//[revert
    /// @dev Also when it is not known whether the account complies
//revert]
    function checkTransaction(address account) external view {
        require(!frozen[account], "Account frozen");
//[revert
        require(blocks[account] == 0, "Account blocked");
        for (uint256 rule = 0; rule < RULE_COUNT; rule++) {
            if (inactive[rule] || actionOf(rule) != EnforcementAction.Revert) continue;
            (bool known, bool violated) = evaluate(rule, account);
            require(known, "Metric or parameter missing");
            require(!violated, "Rule violated");
        }
//revert]
    }

    function isFrozen(address account) external view returns (bool) {
        return frozen[account];
    }

    function getViolationCount(address account) external view returns (uint256) {
        return violationCount[account];
    }

    function getRuleCount() external pure returns (uint256) {
        return RULE_COUNT;
    }

    function getViolationListCount() external view returns (uint256) {
        return violations.length;
    }

    /// @notice The id and the condition of a rule
    function getRule(uint256 ruleIndex)
        external
        pure
        returns (string memory ruleId, string memory condition)
    {
__RULES__        revert("Invalid rule index");
    }

    function actionOf(uint256 ruleIndex) public pure returns (EnforcementAction) {
__ACTIONS__        revert("Invalid rule index");
    }

    function severityOf(uint256 ruleIndex) public pure returns (EnforcementSeverity) {
__SEVERITIES__        revert("Invalid rule index");
    }

    function pause() external onlyRole(OPERATOR_ROLE) {
        _pause();
    }

    function unpause() external onlyRole(OPERATOR_ROLE) {
        _unpause();
    }

//[penalty
    /// @notice Say what a violation of a rule costs
    function setPenalty(uint256 ruleIndex, uint256 amount) external onlyRole(DEFAULT_ADMIN_ROLE) {
        require(actionOf(ruleIndex) == EnforcementAction.Penalty, "No penalty rule");
        require(amount > 0, "Amount required");
        penaltyOf[ruleIndex] = amount;
        emit PenaltySet(ruleIndex, amount);
    }

    /// @notice Deposit ether that penalties are taken from; it pays debts first
    function deposit() external payable {
        deposits[msg.sender] += msg.value;
        uint256 debt = debts[msg.sender];
        if (debt > 0) {
            debts[msg.sender] = 0;
            _charge(msg.sender, debt);
        }
    }

    /// @notice Withdraw a deposit while no violation is pending
    function withdrawDeposit(uint256 amount) external {
        require(!frozen[msg.sender] && pending[msg.sender] == 0, "Violation pending");
        require(deposits[msg.sender] >= amount, "Deposit too small");
        deposits[msg.sender] -= amount;
        _send(msg.sender, amount);
    }

    function collectPenalties(address to) external onlyRole(DEFAULT_ADMIN_ROLE) {
        require(to != address(0), "Recipient required");
        uint256 amount = collectable;
        collectable = 0;
        _send(to, amount);
    }

    function _charge(address account, uint256 amount) private {
        uint256 paid = amount < deposits[account] ? amount : deposits[account];
        deposits[account] -= paid;
        debts[account] += amount - paid;
        collectable += paid;
        emit PenaltyCharged(account, paid);
    }

    function _send(address to, uint256 amount) private {
        (bool sent, ) = to.call{value: amount}("");
        require(sent, "Transfer failed");
    }

//penalty]
//[remediate
    /// @notice Name the contract that remediates
    function setRemediator(IRemediator newRemediator) external onlyRole(DEFAULT_ADMIN_ROLE) {
        require(address(newRemediator).code.length > 0, "No contract");
        remediator = newRemediator;
        emit RemediatorSet(address(newRemediator));
    }

//remediate]
//[metrics
    function _has(bytes32 metric, address account) private view returns (bool) {
        uint256 reportedIn = metrics[metric][account].reportedIn;
        return reportedIn != 0 && block.number <= reportedIn + METRIC_BLOCKS;
    }

//metrics]
    function _score(EnforcementSeverity severity) private pure returns (uint256) {
        if (severity == EnforcementSeverity.Critical) return 100;
        if (severity == EnforcementSeverity.High) return 75;
        if (severity == EnforcementSeverity.Medium) return 50;
        return 25;
    }

    function _detected(uint256 rule, address account, bytes32 evidenceHash) private {
        uint256 violationId = violations.length;
        EnforcementSeverity severity = severityOf(rule);
        uint256 graceEnd = severity == EnforcementSeverity.Critical
            ? block.timestamp
            : block.timestamp + GRACE_PERIOD;
        violations.push(
            Violation(rule, account, block.timestamp, graceEnd, ViolationStatus.Logged, evidenceHash)
        );
        unresolved[rule][account] = violationId + 1;
        violationCount[account]++;
        emit RuleViolationDetected(violationId, account, rule, severity);
        if (severity == EnforcementSeverity.Low) return;
        _setStatus(violationId, ViolationStatus.GracePeriod);
        if (severity != EnforcementSeverity.Critical) {
            emit GracePeriodGranted(violationId, graceEnd);
        } else if (evidenceHash == bytes32(0) && _isReady(rule)) {
            _enforce(violationId);
        }
    }

    /// @dev Whether a critical violation can be enforced while it is detected: one that calls
    /// another contract, or lacks its penalty, waits for `executeEnforcement`
    function _isReady(uint256 rule) private view returns (bool) {
//[penalty
        if (actionOf(rule) == EnforcementAction.Penalty) return penaltyOf[rule] > 0;
//penalty]
        return actionOf(rule) != EnforcementAction.Remediate;
    }

    /// @dev An operator's record, and what a person decides, are not settled by a check
    function _complied(uint256 violationId) private {
        Violation storage violation = violations[violationId];
        if (violation.evidenceHash == bytes32(0) && violation.status != ViolationStatus.Escalated) {
            _setStatus(violationId, ViolationStatus.Resolved);
        }
    }

    function _setStatus(uint256 violationId, ViolationStatus status) private {
        Violation storage violation = violations[violationId];
        address account = violation.violator;
        if (_isPending(violation.status)) pending[account]--;
        if (_isPending(status)) pending[account]++;
//[revert
        if (actionOf(violation.ruleIndex) == EnforcementAction.Revert) {
            if (violation.status == ViolationStatus.Enforced) blocks[account]--;
            if (status == ViolationStatus.Enforced) blocks[account]++;
        }
//revert]
        violation.status = status;
        if (status == ViolationStatus.Resolved) {
            delete unresolved[violation.ruleIndex][account];
            emit ViolationResolved(violationId);
        }
    }

    function _isPending(ViolationStatus status) private pure returns (bool) {
        return status == ViolationStatus.GracePeriod || status == ViolationStatus.Escalated;
    }

    function _freeze(address account) private {
        frozen[account] = true;
        emit AccountFrozen(account, block.timestamp);
    }

    function _enforce(uint256 violationId) private {
        Violation storage violation = violations[violationId];
        EnforcementAction action = actionOf(violation.ruleIndex);
//[notify
__NOTIFY__
//notify]
//[escalating
        if (action == EnforcementAction.Escalate) {
            _setStatus(violationId, ViolationStatus.Escalated);
            emit ViolationEscalated(violationId, msg.sender);
            return;
        }
//escalating]
        _setStatus(violationId, ViolationStatus.Enforced);
//[freeze
        if (action == EnforcementAction.Freeze) {
            _freeze(violation.violator);
        }
//freeze]
//[penalty
        if (action == EnforcementAction.Penalty) {
            require(penaltyOf[violation.ruleIndex] > 0, "Penalty not set");
            _charge(violation.violator, penaltyOf[violation.ruleIndex]);
        }
//penalty]
//[remediate
        if (action == EnforcementAction.Remediate) {
            require(address(remediator) != address(0), "No remediator");
            remediator.remediate(violation.ruleIndex, violation.violator);
            (bool known, bool violated) = evaluate(violation.ruleIndex, violation.violator);
            require(known && !violated, "Not remediated");
        }
//remediate]
        emit EnforcementExecuted(violationId, action, block.timestamp);
    }
}
