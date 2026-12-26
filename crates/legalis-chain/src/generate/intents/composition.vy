# @version ^0.3.10
# @title __NAME__
# @notice Several intents that belong together
# @dev Order: __ORDER__. __FAILURE__
# A solver brings each outcome about, and is paid when it is there.
__NOTES__
__SOLVER__enum CompositionStatus:
    PENDING
    EXECUTING
    COMPLETED
    PARTIALLY_COMPLETED

enum IntentStatus:
    COMPLETED
    FAILED

# How one intent is carried out
struct Step:
    index: uint256
    # A contract with the interface IntentSolver, or 0 for an outcome that is there
    solver: address
    # Wei that the solver is given, and wei that it is paid afterwards
    amount: uint256
    fee: uint256
    # Most gas for the solver
    gas_limit: uint256
    instructions: Bytes[1024]

INTENT_COUNT: public(constant(uint256)) = __COUNT__
ATOMIC: public(constant(bool)) = __ATOMIC__
composition_id: public(String[64])
owner: public(immutable(address))
status: public(CompositionStatus)
# Neither of the two while an intent is open
intent_status: public(HashMap[uint256, IntentStatus])

event CompositionStarted:
    id: String[64]
    intent_count: uint256

event IntentExecuted:
    intent_index: indexed(uint256)
    solver: indexed(address)
    fee: uint256
//[catches

event IntentFailed:
    intent_index: indexed(uint256)
//catches]
//[continue

event IntentSkipped:
    intent_index: indexed(uint256)
//continue]

event CompositionCompleted:
    id: String[64]
    completed_count: uint256

@external
@payable
def __init__():
    owner = msg.sender
    self.composition_id = "__ID__"
    self.status = CompositionStatus.PENDING

@external
@payable
def __default__():
    pass

@internal
@pure
def _deadline_of(index: uint256) -> uint256:
__DEADLINES__    raise "Invalid index"

@internal
@pure
def _max_fee_bps_of(index: uint256) -> uint256:
__FEES__    raise "Invalid index"

@external
@pure
def intent_name(index: uint256) -> String[64]:
    """The id of an intent"""
__NAMES__    raise "Invalid index"

@external
@pure
def deadline_of(index: uint256) -> uint256:
    """Last second for an intent"""
    return self._deadline_of(index)

@external
@pure
def max_fee_bps_of(index: uint256) -> uint256:
    """Most that the solver of an intent is paid, in basis points of its ether"""
    return self._max_fee_bps_of(index)

@internal
@view
def _preconditions(index: uint256) -> bool:
    assert index < INTENT_COUNT, "Invalid index"
__PRECONDITIONS__    return True

@internal
@view
def _postconditions(index: uint256) -> bool:
    assert index < INTENT_COUNT, "Invalid index"
__POSTCONDITIONS__    return True

@external
@view
def check_preconditions(index: uint256) -> bool:
    """Whether the preconditions of an intent hold now"""
    return self._preconditions(index)

@external
@view
def check_postconditions(index: uint256) -> bool:
    """Whether the postconditions of an intent hold now"""
    return self._postconditions(index)

@internal
@pure
def _has_postconditions(index: uint256) -> bool:
    has: uint256 = __HAS_POST__
    return (has >> index) & 1 == 1

@internal
@pure
def _before(index: uint256) -> uint256:
    """Bit i is set when intent i comes before this one"""
__BEFORE__    return 0

//[continue
@internal
@view
def _needs_are_met(index: uint256) -> bool:
    """Whether the intents that this one asks for were completed"""
    needs: uint256 = 0
__NEEDS__    for i in range(INTENT_COUNT):
        if (needs >> i) & 1 == 1 and self.intent_status[i] != IntentStatus.COMPLETED:
            return False
    return True

//continue]
@internal
@view
def _is_open(index: uint256) -> bool:
    assert index < INTENT_COUNT, "Invalid index"
    return self.intent_status[index] == empty(IntentStatus)

@internal
@view
def _may_run(index: uint256) -> bool:
    if not self._is_open(index):
        return False
    before: uint256 = self._before(index)
    for i in range(INTENT_COUNT):
        if (before >> i) & 1 == 1:
//[continue
            if self._is_open(i):
                return False
//continue]
//[!continue
            if self.intent_status[i] != IntentStatus.COMPLETED:
                return False
//!continue]
    return True

@external
@view
def may_run(index: uint256) -> bool:
//[continue
    """Whether an intent is open and all that come before it are done or failed"""
//continue]
//[!continue
    """Whether an intent is open and all that come before it are done"""
//!continue]
    return self._may_run(index)

@internal
@view
def _progress() -> uint256:
    completed: uint256 = 0
    for i in range(INTENT_COUNT):
        if self.intent_status[i] == IntentStatus.COMPLETED:
            completed += 1
    return completed

@external
@view
def get_progress() -> (uint256, uint256):
    """The number of completed intents, and of all"""
    return self._progress(), INTENT_COUNT

@internal
@view
def _intent_id_of(index: uint256) -> bytes32:
    return keccak256(_abi_encode(chain.id, self, index))

@external
@view
def intent_id_of(index: uint256) -> bytes32:
    """The name of an intent for solvers"""
    return self._intent_id_of(index)

@internal
def _send(to: address, amount: uint256):
    if amount > 0:
        raw_call(to, b"", value=amount)

@internal
def _carry_out(step: Step):
    index: uint256 = step.index
    assert block.timestamp <= self._deadline_of(index), "Intent expired"
    assert self._preconditions(index), "Preconditions not met"
    if step.solver == empty(address):
        assert self._has_postconditions(index) and self._postconditions(index), "Solver required"
        assert step.amount == 0 and step.fee == 0, "Nobody to pay"
        return
    # Nobody is paid for what is there already.
    if self._has_postconditions(index):
        assert not self._postconditions(index), "Outcome already there"
    assert step.solver.is_contract, "Solver has no code"
    assert step.fee <= step.amount * self._max_fee_bps_of(index) / 10000, "Fee too high"
    assert self.balance >= step.amount + step.fee, "Not enough ether"
//[gas
    max_gas: uint256 = max_value(uint256)
__MAX_GAS__    assert step.gas_limit <= max_gas, "Above the gas limit"
//gas]
//[output
    rest: uint256 = self.balance - step.amount
//output]
    IntentSolver(step.solver).solve(
        self._intent_id_of(index), step.instructions, value=step.amount, gas=step.gas_limit
    )
//[output
    min_output: uint256 = 0
__MIN_OUTPUT__    assert self.balance >= rest + min_output, "Output too small"
//output]
    self._send(step.solver, step.fee)
    assert self._postconditions(index), "Postconditions not met"

@internal
def _completed(step: Step):
    self.intent_status[step.index] = IntentStatus.COMPLETED
    log IntentExecuted(step.index, step.solver, step.fee)
//[catches

@external
def execute_step(step: Step):
    """The call that execute_composition can catch"""
    assert msg.sender == self, "Internal only"
    self._carry_out(step)

@internal
def _try_step(step: Step) -> bool:
    # Too little gas would look like a failure of the solver.
    needed: uint256 = step.gas_limit + step.gas_limit / 32 + 200000
    assert msg.gas > needed + needed / 32 + 100000, "More gas needed"
    done: bool = raw_call(
        self,
        _abi_encode(step, method_id=method_id("execute_step((uint256,address,uint256,uint256,uint256,bytes))")),
        revert_on_failure=False
    )
    if done:
        self._completed(step)
    else:
        log IntentFailed(step.index)
    return done
//catches]
//[revert

@external
@payable
@nonreentrant("composition")
def execute_composition(steps: DynArray[Step, INTENT_COUNT]):
    """Carry out all intents, or none: one step per intent, in an order that may_run allows"""
    assert msg.sender == owner, "Not authorized"
    assert self.status == CompositionStatus.PENDING, "Invalid status"
    assert len(steps) == INTENT_COUNT, "Every intent needs a step"
    self.status = CompositionStatus.EXECUTING
    log CompositionStarted(self.composition_id, INTENT_COUNT)
    for step in steps:
        assert self._may_run(step.index), "Not its turn"
        self._carry_out(step)
        self._completed(step)
    self.status = CompositionStatus.COMPLETED
    log CompositionCompleted(self.composition_id, INTENT_COUNT)
//revert]
//[continue

@external
@payable
@nonreentrant("composition")
def execute_composition(steps: DynArray[Step, INTENT_COUNT]):
    """
    Carry out every intent, one step each, in an order that may_run allows. One that fails is
    given up, and the others go on
    """
    assert msg.sender == owner, "Not authorized"
    assert self.status == CompositionStatus.PENDING, "Invalid status"
    assert len(steps) == INTENT_COUNT, "Every intent needs a step"
    self.status = CompositionStatus.EXECUTING
    log CompositionStarted(self.composition_id, INTENT_COUNT)
    completed: uint256 = 0
    for step in steps:
        assert self._may_run(step.index), "Not its turn"
        if not self._needs_are_met(step.index):
            self.intent_status[step.index] = IntentStatus.FAILED
            log IntentSkipped(step.index)
        elif self._try_step(step):
            completed += 1
        else:
            self.intent_status[step.index] = IntentStatus.FAILED
    if completed == INTENT_COUNT:
        self.status = CompositionStatus.COMPLETED
    else:
        self.status = CompositionStatus.PARTIALLY_COMPLETED
    log CompositionCompleted(self.composition_id, completed)
//continue]
//[partial

@external
@payable
@nonreentrant("composition")
def execute_composition(steps: DynArray[Step, INTENT_COUNT]):
    """
    Carry out some of the open intents, in an order that may_run allows. What fails can be
    tried again
    """
    assert msg.sender == owner, "Not authorized"
    assert self.status in (CompositionStatus.PENDING | CompositionStatus.EXECUTING), "Invalid status"
    assert len(steps) > 0, "No steps"
    if self.status == CompositionStatus.PENDING:
        self.status = CompositionStatus.EXECUTING
        log CompositionStarted(self.composition_id, INTENT_COUNT)
    for step in steps:
        # After a failure, what waits for it stays open.
        if self._may_run(step.index):
            self._try_step(step)
        else:
            assert self._is_open(step.index), "Intent not pending"
            log IntentFailed(step.index)
    completed: uint256 = self._progress()
    if completed == INTENT_COUNT:
        self.status = CompositionStatus.COMPLETED
        log CompositionCompleted(self.composition_id, completed)

@external
@nonreentrant("composition")
def finish():
    """Leave the open intents undone"""
    assert msg.sender == owner, "Not authorized"
    assert self.status == CompositionStatus.EXECUTING, "Invalid status"
    self.status = CompositionStatus.PARTIALLY_COMPLETED
    log CompositionCompleted(self.composition_id, self._progress())
//partial]

@external
@nonreentrant("composition")
def withdraw(amount: uint256):
    """Take ether that the intents do not need"""
    assert msg.sender == owner, "Not authorized"
    self._send(owner, amount)
