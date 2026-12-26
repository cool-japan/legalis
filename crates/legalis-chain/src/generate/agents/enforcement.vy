# @version ^0.3.10
# @title __NAME__
# @notice An agent that checks accounts by rules and acts on violations
# @dev A rule is violated while its condition holds. Anybody can have the accounts checked and
# due violations enforced: what happens follows from the rules. Other contracts honour the
# outcome when they call check_transaction before they act for an account

//[remediate
# Brings an account back into line with a rule
interface Remediator:
    def remediate(rule_index: uint256, account: address): nonpayable

//remediate]
enum EnforcementAction:
    FREEZE
    REVERT
    PENALTY
    NOTIFY
    ESCALATE
    REMEDIATE

enum EnforcementSeverity:
    CRITICAL
    HIGH
    MEDIUM
    LOW

enum ViolationStatus:
    LOGGED
    GRACE_PERIOD
    ENFORCED
    RESOLVED
    ESCALATED

struct Violation:
    rule_index: uint256
    violator: address
    detected_at: uint256
    grace_period_end: uint256
    status: ViolationStatus
    # Of what an operator recorded, 0 for what the agent found
    evidence_hash: bytes32

agent_id: public(String[64])
RULE_COUNT: public(constant(uint256)) = __COUNT__
# Blocks between two checks of all accounts
MONITORING_INTERVAL: public(constant(uint256)) = __INTERVAL__
# Severity from which on violations are enforced without an operator. Critical is 100, High 75,
# Medium 50; Low is only logged
EXECUTION_THRESHOLD: public(constant(uint256)) = __THRESHOLD__
# Seconds to end a violation before it is enforced; none for critical ones
GRACE_PERIOD: public(constant(uint256)) = __GRACE__
# Accounts that one call of execute_monitoring checks
ACCOUNTS_PER_CALL: public(constant(uint256)) = 20

admin: public(immutable(address))
is_operator: public(HashMap[address, bool])
paused: public(bool)

accounts: public(HashMap[uint256, address])
account_count: public(uint256)
# Position in accounts plus 1
position: HashMap[address, uint256]
# Next account to check in the current round, 0 between rounds
cursor: public(uint256)
# Block in which the last round began
last_monitoring: public(uint256)

violations: public(HashMap[uint256, Violation])
violation_list_count: public(uint256)
# Number of the unresolved violation of a rule by an account, plus 1
unresolved: HashMap[uint256, HashMap[address, uint256]]
violation_count: public(HashMap[address, uint256])
frozen: public(HashMap[address, bool])
# Violations that are not decided yet
pending: public(HashMap[address, uint256])
# Rules that are switched off
inactive: public(HashMap[uint256, bool])
//[escalate
is_escalator: public(HashMap[address, bool])
//escalate]
//[revert
# Enforced violations that block the transactions of an account
blocks: public(HashMap[address, uint256])
//revert]
//[parameters
# Limits in the conditions, by the hash of their name
parameters: public(HashMap[bytes32, uint256])
is_parameter_set: public(HashMap[bytes32, bool])
//parameters]
//[metrics
# Blocks after which a metric is too old
METRIC_BLOCKS: public(constant(uint256)) = 2 * MONITORING_INTERVAL

struct Metric:
    value: uint256
    reported_in: uint256

# What the reporter sent, by the hash of the name of the metric
metrics: public(HashMap[bytes32, HashMap[address, Metric]])
reporter: public(address)
//metrics]
//[penalty
# Wei to pay for a violation of a rule
penalty_of: public(HashMap[uint256, uint256])
deposits: public(HashMap[address, uint256])
# Penalties that no deposit covered
debts: public(HashMap[address, uint256])
collectable: public(uint256)
//penalty]
//[remediate
remediator: public(address)
//remediate]

event OperatorSet:
    account: indexed(address)
    accepted: bool

event AccountTracked:
    account: indexed(address)
    tracked: bool

event RuleActiveSet:
    rule_index: indexed(uint256)
    active: bool

event RuleViolationDetected:
    violation_id: indexed(uint256)
    violator: indexed(address)
    rule_index: uint256
    severity: EnforcementSeverity

event EnforcementExecuted:
    violation_id: indexed(uint256)
    action: EnforcementAction
    timestamp: uint256

event ViolationResolved:
    violation_id: indexed(uint256)

event AccountFrozen:
    account: indexed(address)
    timestamp: uint256

event AccountUnfrozen:
    account: indexed(address)
    timestamp: uint256

# not_evaluated counts the rules that lacked a metric or a parameter
event MonitoringExecuted:
    timestamp: uint256
    violations_found: uint256
    not_evaluated: uint256

event PausedSet:
    paused: bool
//[notify

event Notified:
    recipient: indexed(address)
    violation_id: indexed(uint256)
//notify]
//[escalate

event EscalatorSet:
    account: indexed(address)
    accepted: bool

event ViolationEscalated:
    violation_id: indexed(uint256)
    escalated_by: indexed(address)

event EscalationDecided:
    violation_id: indexed(uint256)
    decided_by: indexed(address)
    upheld: bool
//escalate]
//[parameters

event ParameterSet:
    name: String[32]
    value: uint256
//parameters]
//[metrics

event ReporterSet:
    reporter: address

event MetricReported:
    account: indexed(address)
    metric: String[32]
    value: uint256
//metrics]
//[penalty

event PenaltySet:
    rule_index: indexed(uint256)
    amount: uint256

event PenaltyCharged:
    account: indexed(address)
    amount: uint256
//penalty]
//[remediate

event RemediatorSet:
    remediator: address
//remediate]

@external
def __init__(__PARAMETERS__):
    admin = msg.sender
    self.agent_id = "__AGENT__"
    self.is_operator[msg.sender] = True
//[escalate
    self.is_escalator[msg.sender] = True
//escalate]
//[metrics
    assert first_reporter != empty(address), "Reporter required"
    self.reporter = first_reporter
//metrics]
    self.last_monitoring = block.number

@external
def set_operator(account: address, accepted: bool):
    assert msg.sender == admin, "Only the admin"
    self.is_operator[account] = accepted
    log OperatorSet(account, accepted)

//[escalate
@external
def set_escalator(account: address, accepted: bool):
    assert msg.sender == admin, "Only the admin"
    self.is_escalator[account] = accepted
    log EscalatorSet(account, accepted)

//escalate]
@external
def track_account(account: address):
    """Check an account from now on"""
    assert self.is_operator[msg.sender], "Only an operator"
    assert account != empty(address) and self.position[account] == 0, "Invalid account"
    self.accounts[self.account_count] = account
    self.account_count += 1
    self.position[account] = self.account_count
    log AccountTracked(account, True)

@external
def untrack_account(account: address):
    """Do not check an account any more"""
    assert self.is_operator[msg.sender], "Only an operator"
    # The last account takes its place, and a running round could miss that one.
    assert self.cursor == 0, "Round running"
    at: uint256 = self.position[account]
    assert at != 0, "Not tracked"
    last: address = self.accounts[self.account_count - 1]
    self.accounts[at - 1] = last
    self.position[last] = at
    self.position[account] = 0
    self.account_count -= 1
    self.accounts[self.account_count] = empty(address)
    log AccountTracked(account, False)

@external
def set_rule_active(rule_index: uint256, active: bool):
    """Switch a rule off, or on again"""
    assert self.is_operator[msg.sender], "Only an operator"
    assert rule_index < RULE_COUNT, "Invalid rule index"
    self.inactive[rule_index] = not active
    log RuleActiveSet(rule_index, active)

//[parameters
@external
def set_parameter(name: String[32], amount: uint256):
    """Set a limit that the conditions name"""
    assert msg.sender == admin, "Only the admin"
    key: bytes32 = keccak256(name)
    assert __IS_PARAMETER__, "Unknown parameter"
    self.parameters[key] = amount
    self.is_parameter_set[key] = True
    log ParameterSet(name, amount)

//parameters]
//[metrics
@external
def set_reporter(new_reporter: address):
    assert msg.sender == admin, "Only the admin"
    assert new_reporter != empty(address), "Reporter required"
    self.reporter = new_reporter
    log ReporterSet(new_reporter)

@external
def report_metric(account: address, metric: String[32], amount: uint256):
    """Report a metric of an account"""
    assert msg.sender == self.reporter, "Only the reporter"
    key: bytes32 = keccak256(metric)
    assert __IS_METRIC__, "Unknown metric"
    self.metrics[key][account] = Metric({value: amount, reported_in: block.number})
    log MetricReported(account, metric, amount)

@internal
@view
def _has(metric: bytes32, account: address) -> bool:
    reported_in: uint256 = self.metrics[metric][account].reported_in
    return reported_in != 0 and block.number <= reported_in + METRIC_BLOCKS

//metrics]
@internal
@pure
def _action_of(rule_index: uint256) -> EnforcementAction:
__ACTIONS__    raise "Invalid rule index"

@internal
@pure
def _severity_of(rule_index: uint256) -> EnforcementSeverity:
__SEVERITIES__    raise "Invalid rule index"

@internal
@pure
def _score(severity: EnforcementSeverity) -> uint256:
    if severity == EnforcementSeverity.CRITICAL:
        return 100
    if severity == EnforcementSeverity.HIGH:
        return 75
    if severity == EnforcementSeverity.MEDIUM:
        return 50
    return 25

@internal
@view
def _evaluate(rule_index: uint256, account: address) -> (bool, bool):
__EVALUATE__    raise "Invalid rule index"

@external
@view
def evaluate(rule_index: uint256, account: address) -> (bool, bool):
    """
    Whether everything that the condition of a rule needs is there, and whether the account
    violates the rule now
    """
    return self._evaluate(rule_index, account)

@internal
@pure
def _is_pending(status: ViolationStatus) -> bool:
    return status == ViolationStatus.GRACE_PERIOD or status == ViolationStatus.ESCALATED

@internal
def _set_status(violation_id: uint256, status: ViolationStatus):
    account: address = self.violations[violation_id].violator
    rule_index: uint256 = self.violations[violation_id].rule_index
    before: ViolationStatus = self.violations[violation_id].status
    if self._is_pending(before):
        self.pending[account] -= 1
    if self._is_pending(status):
        self.pending[account] += 1
//[revert
    if self._action_of(rule_index) == EnforcementAction.REVERT:
        if before == ViolationStatus.ENFORCED:
            self.blocks[account] -= 1
        if status == ViolationStatus.ENFORCED:
            self.blocks[account] += 1
//revert]
    self.violations[violation_id].status = status
    if status == ViolationStatus.RESOLVED:
        self.unresolved[rule_index][account] = 0
        log ViolationResolved(violation_id)

@internal
def _freeze(account: address):
    self.frozen[account] = True
    log AccountFrozen(account, block.timestamp)

//[penalty
@internal
def _charge(account: address, amount: uint256):
    paid: uint256 = min(amount, self.deposits[account])
    self.deposits[account] -= paid
    self.debts[account] += amount - paid
    self.collectable += paid
    log PenaltyCharged(account, paid)

//penalty]
@internal
def _enforce(violation_id: uint256):
    account: address = self.violations[violation_id].violator
    rule_index: uint256 = self.violations[violation_id].rule_index
    action: EnforcementAction = self._action_of(rule_index)
//[notify
__NOTIFY__
//notify]
//[escalating
    if action == EnforcementAction.ESCALATE:
        self._set_status(violation_id, ViolationStatus.ESCALATED)
        log ViolationEscalated(violation_id, msg.sender)
        return
//escalating]
    self._set_status(violation_id, ViolationStatus.ENFORCED)
//[freeze
    if action == EnforcementAction.FREEZE:
        self._freeze(account)
//freeze]
//[penalty
    if action == EnforcementAction.PENALTY:
        assert self.penalty_of[rule_index] > 0, "Penalty not set"
        self._charge(account, self.penalty_of[rule_index])
//penalty]
//[remediate
    if action == EnforcementAction.REMEDIATE:
        assert self.remediator != empty(address), "No remediator"
        Remediator(self.remediator).remediate(rule_index, account)
        known: bool = False
        violated: bool = False
        known, violated = self._evaluate(rule_index, account)
        assert known and not violated, "Not remediated"
//remediate]
    log EnforcementExecuted(violation_id, action, block.timestamp)

@internal
@view
def _is_ready(rule_index: uint256) -> bool:
    """
    Whether a critical violation can be enforced while it is detected: one that calls another
    contract, or lacks its penalty, waits for execute_enforcement
    """
//[penalty
    if self._action_of(rule_index) == EnforcementAction.PENALTY:
        return self.penalty_of[rule_index] > 0
//penalty]
    return self._action_of(rule_index) != EnforcementAction.REMEDIATE

@internal
def _detected(rule_index: uint256, account: address, evidence_hash: bytes32):
    violation_id: uint256 = self.violation_list_count
    severity: EnforcementSeverity = self._severity_of(rule_index)
    grace_end: uint256 = block.timestamp
    if severity != EnforcementSeverity.CRITICAL:
        grace_end += GRACE_PERIOD
    self.violations[violation_id] = Violation({
        rule_index: rule_index,
        violator: account,
        detected_at: block.timestamp,
        grace_period_end: grace_end,
        status: ViolationStatus.LOGGED,
        evidence_hash: evidence_hash
    })
    self.violation_list_count += 1
    self.unresolved[rule_index][account] = violation_id + 1
    self.violation_count[account] += 1
    log RuleViolationDetected(violation_id, account, rule_index, severity)
    if severity == EnforcementSeverity.LOW:
        return
    self._set_status(violation_id, ViolationStatus.GRACE_PERIOD)
    if severity == EnforcementSeverity.CRITICAL and evidence_hash == empty(bytes32):
        if self._is_ready(rule_index):
            self._enforce(violation_id)

@external
@nonreentrant("agent")
def execute_monitoring():
    """
    Check the tracked accounts, ACCOUNTS_PER_CALL per call until the round is over. Anybody may
    call it. Who does not violate a rule any more is let off
    """
    assert not self.paused, "Paused"
    start: uint256 = self.cursor
    if start == 0:
        assert block.number >= self.last_monitoring + MONITORING_INTERVAL, "Monitoring interval not elapsed"
        self.last_monitoring = block.number
    found: uint256 = 0
    not_evaluated: uint256 = 0
    end: uint256 = min(start + ACCOUNTS_PER_CALL, self.account_count)
    for step in range(ACCOUNTS_PER_CALL):
        if start + step >= end:
            break
        account: address = self.accounts[start + step]
        for rule_index in range(RULE_COUNT):
            if self.inactive[rule_index]:
                continue
            known: bool = False
            violated: bool = False
            known, violated = self._evaluate(rule_index, account)
            open: uint256 = self.unresolved[rule_index][account]
            if not known:
                not_evaluated += 1
            elif violated and open == 0:
                self._detected(rule_index, account, empty(bytes32))
                found += 1
            elif not violated and open != 0:
                # An operator's record, and what a person decides, are not settled by a check.
                if self.violations[open - 1].evidence_hash == empty(bytes32):
                    if self.violations[open - 1].status != ViolationStatus.ESCALATED:
                        self._set_status(open - 1, ViolationStatus.RESOLVED)
    if end == self.account_count:
        self.cursor = 0
    else:
        self.cursor = end
    log MonitoringExecuted(block.timestamp, found, not_evaluated)

@external
@nonreentrant("agent")
def record_violation(rule_index: uint256, violator: address, evidence_hash: bytes32):
    """Record a violation that was found off-chain, with the hash of the evidence"""
    assert self.is_operator[msg.sender], "Only an operator"
    assert rule_index < RULE_COUNT, "Invalid rule index"
    assert not self.inactive[rule_index], "Rule not active"
    assert violator != empty(address) and evidence_hash != empty(bytes32), "Evidence required"
    assert self.unresolved[rule_index][violator] == 0, "Already recorded"
    self._detected(rule_index, violator, evidence_hash)

@external
@nonreentrant("agent")
def execute_enforcement(violation_id: uint256):
    """
    Enforce a violation whose grace period is over. Anybody may, from EXECUTION_THRESHOLD on;
    otherwise an operator. Who has come back into line is let off
    """
    assert not self.paused, "Paused"
    assert violation_id < self.violation_list_count, "Invalid violation"
    assert self.violations[violation_id].status == ViolationStatus.GRACE_PERIOD, "Invalid status"
    assert block.timestamp >= self.violations[violation_id].grace_period_end, "Grace period not expired"
    rule_index: uint256 = self.violations[violation_id].rule_index
    if self._score(self._severity_of(rule_index)) < EXECUTION_THRESHOLD:
        assert self.is_operator[msg.sender], "Below the execution threshold"
    if self.violations[violation_id].evidence_hash == empty(bytes32):
        known: bool = False
        violated: bool = False
        known, violated = self._evaluate(rule_index, self.violations[violation_id].violator)
        assert known, "Metric or parameter missing"
        if not violated:
            self._set_status(violation_id, ViolationStatus.RESOLVED)
            return
    self._enforce(violation_id)

//[escalate
@external
@nonreentrant("agent")
def escalate_violation(violation_id: uint256):
    """Leave a violation to a person"""
    assert self.is_escalator[msg.sender], "Only an escalator"
    assert violation_id < self.violation_list_count, "Invalid violation"
    assert self.violations[violation_id].status == ViolationStatus.GRACE_PERIOD, "Invalid status"
    self._set_status(violation_id, ViolationStatus.ESCALATED)
    log ViolationEscalated(violation_id, msg.sender)

@external
@nonreentrant("agent")
def decide_escalation(violation_id: uint256, upheld: bool):
    """
    Decide a violation that was escalated. When upheld it is enforced: as its rule says, or by
    freezing the account when the rule says no more than to escalate
    """
    assert self.is_escalator[msg.sender], "Only an escalator"
    assert violation_id < self.violation_list_count, "Invalid violation"
    assert self.violations[violation_id].status == ViolationStatus.ESCALATED, "Invalid status"
    log EscalationDecided(violation_id, msg.sender, upheld)
    if not upheld:
        self._set_status(violation_id, ViolationStatus.RESOLVED)
    elif self._action_of(self.violations[violation_id].rule_index) == EnforcementAction.ESCALATE:
        self._set_status(violation_id, ViolationStatus.ENFORCED)
        self._freeze(self.violations[violation_id].violator)
    else:
        self._enforce(violation_id)

//escalate]
@external
@nonreentrant("agent")
def resolve_violation(violation_id: uint256):
    """Settle a violation, whatever its status. An account that was frozen stays so"""
    assert self.is_operator[msg.sender], "Only an operator"
    assert violation_id < self.violation_list_count, "Invalid violation"
    assert self.violations[violation_id].status != ViolationStatus.RESOLVED, "Already resolved"
    self._set_status(violation_id, ViolationStatus.RESOLVED)

@external
def freeze_account(account: address):
    assert self.is_operator[msg.sender], "Only an operator"
    self._freeze(account)

@external
def unfreeze_account(account: address):
    assert self.is_operator[msg.sender], "Only an operator"
    self.frozen[account] = False
    log AccountUnfrozen(account, block.timestamp)

@external
@view
def check_transaction(account: address):
//[revert
    """Reverts when an account may not act, also when it is not known whether it complies"""
//revert]
//[!revert
    """Reverts when an account may not act"""
//!revert]
    assert not self.frozen[account], "Account frozen"
//[revert
    assert self.blocks[account] == 0, "Account blocked"
    for rule_index in range(RULE_COUNT):
        if self.inactive[rule_index]:
            continue
        if self._action_of(rule_index) != EnforcementAction.REVERT:
            continue
        known: bool = False
        violated: bool = False
        known, violated = self._evaluate(rule_index, account)
        assert known, "Metric or parameter missing"
        assert not violated, "Rule violated"
//revert]

@external
@view
def is_frozen(account: address) -> bool:
    return self.frozen[account]

@external
@pure
def get_rule(rule_index: uint256) -> (String[64], String[256]):
    """The id and the condition of a rule"""
__RULES__    raise "Invalid rule index"

@external
@pure
def action_of(rule_index: uint256) -> EnforcementAction:
    return self._action_of(rule_index)

@external
@pure
def severity_of(rule_index: uint256) -> EnforcementSeverity:
    return self._severity_of(rule_index)

@external
def set_paused(paused: bool):
    assert self.is_operator[msg.sender], "Only an operator"
    self.paused = paused
    log PausedSet(paused)
//[penalty

@external
def set_penalty(rule_index: uint256, amount: uint256):
    """Say what a violation of a rule costs"""
    assert msg.sender == admin, "Only the admin"
    assert self._action_of(rule_index) == EnforcementAction.PENALTY, "No penalty rule"
    assert amount > 0, "Amount required"
    self.penalty_of[rule_index] = amount
    log PenaltySet(rule_index, amount)

@external
@payable
@nonreentrant("agent")
def deposit():
    """Deposit ether that penalties are taken from; it pays debts first"""
    self.deposits[msg.sender] += msg.value
    debt: uint256 = self.debts[msg.sender]
    if debt > 0:
        self.debts[msg.sender] = 0
        self._charge(msg.sender, debt)

@external
@nonreentrant("agent")
def withdraw_deposit(amount: uint256):
    """Withdraw a deposit while no violation is pending"""
    assert not self.frozen[msg.sender] and self.pending[msg.sender] == 0, "Violation pending"
    assert self.deposits[msg.sender] >= amount, "Deposit too small"
    self.deposits[msg.sender] -= amount
    raw_call(msg.sender, b"", value=amount)

@external
@nonreentrant("agent")
def collect_penalties(to: address):
    assert msg.sender == admin, "Only the admin"
    assert to != empty(address), "Recipient required"
    amount: uint256 = self.collectable
    self.collectable = 0
    raw_call(to, b"", value=amount)
//penalty]
//[remediate

@external
def set_remediator(new_remediator: address):
    """Name the contract that remediates"""
    assert msg.sender == admin, "Only the admin"
    assert new_remediator.is_contract, "No contract"
    self.remediator = new_remediator
    log RemediatorSet(new_remediator)
//remediate]
