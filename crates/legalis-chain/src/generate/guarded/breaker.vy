# @version ^0.3.10
"""
@title __NAME__
@notice Holds ether that operators pay out, until the circuit breaks
@dev Trusts the operators with what the limits leave to them, and the owner with all of it
"""

event Deposited:
    sender: indexed(address)
    amount: uint256

event Executed:
    operator: indexed(address)
    to: indexed(address)
    amount: uint256

event CircuitBroken:
    reason: String[100]
    timestamp: uint256

event CircuitReset:
    timestamp: uint256

event OperatorSet:
    operator: indexed(address)
    allowed: bool

event OwnershipTransferred:
    previous_owner: indexed(address)
    new_owner: indexed(address)

# Seconds that the circuit stays broken at least
COOLDOWN_PERIOD: public(constant(uint256)) = __COOLDOWN__
//[volume
# Most wei that leave in one block
MAX_VOLUME: public(constant(uint256)) = __VOLUME__
//volume]
//[count
# Most payments in one block
MAX_TX_PER_BLOCK: public(constant(uint256)) = __COUNT__
//count]

owner: public(address)
pending_owner: public(address)
# Who may pay out and break the circuit, besides the owner
is_operator: public(HashMap[address, bool])
# When the circuit was broken; 0 if it was not, or was reset
broken_at: public(uint256)
//[volume
volume_this_block: public(uint256)
//volume]
//[count
tx_count_this_block: public(uint256)
//count]
//[limits
last_block_number: public(uint256)
//limits]

@external
def __init__():
    self.owner = msg.sender

@external
@payable
def __default__():
    log Deposited(msg.sender, msg.value)

@internal
@view
def _circuit_broken() -> bool:
//[timed
    return self.broken_at != 0 and block.timestamp < self.broken_at + COOLDOWN_PERIOD
//timed]
//[!timed
    return self.broken_at != 0
//!timed]

@external
@view
def circuit_broken() -> bool:
    """
    @notice Whether payments are stopped
    """
    return self._circuit_broken()

@internal
def _break(reason: String[100]):
    self.broken_at = block.timestamp
    log CircuitBroken(reason, block.timestamp)

@external
def transfer_ownership(new_owner: address):
    """
    @notice Offer the ownership to an account, which has to accept it
    """
    assert msg.sender == self.owner, "Not owner"
    self.pending_owner = new_owner

@external
def accept_ownership():
    assert msg.sender == self.pending_owner, "Not the new owner"
    log OwnershipTransferred(self.owner, msg.sender)
    self.owner = msg.sender
    self.pending_owner = empty(address)

@external
def set_operator(operator: address, allowed: bool):
    assert msg.sender == self.owner, "Not owner"
    self.is_operator[operator] = allowed
    log OperatorSet(operator, allowed)

@external
def break_circuit(reason: String[100]):
    """
    @notice Stop all payments
    """
    assert self.is_operator[msg.sender] or msg.sender == self.owner, "Not an operator"
    self._break(reason)

@external
def reset_circuit():
    """
    @notice Allow payments again, after the cooldown
    """
    assert msg.sender == self.owner, "Not owner"
    assert self.broken_at != 0, "Circuit not broken"
    assert block.timestamp >= self.broken_at + COOLDOWN_PERIOD, "Cooldown period not elapsed"
    self.broken_at = 0
    log CircuitReset(block.timestamp)

@external
@nonreentrant("lock")
def execute(to: address, amount: uint256) -> bool:
    """
    @notice Pay `amount` wei to `to`
//[auto
    @return False when the payment would exceed a limit: the circuit is broken then, and
            nothing is paid. The call does not fail, because that would undo the breaking.
//auto]
//[!auto
    @return Always True: a payment that is refused fails
//!auto]
    """
    assert self.is_operator[msg.sender] or msg.sender == self.owner, "Not an operator"
    assert not self._circuit_broken(), "Circuit breaker activated"
    assert to != empty(address), "Invalid recipient"
    assert amount <= self.balance, "Insufficient balance"
//[limits
    if block.number != self.last_block_number:
        self.last_block_number = block.number
//[volume
        self.volume_this_block = 0
//volume]
//[count
        self.tx_count_this_block = 0
//count]
//limits]
//[count
    if self.tx_count_this_block >= MAX_TX_PER_BLOCK:
//[auto
        self._break("Too many transactions in block")
        return False
//auto]
//[!auto
        raise "Too many transactions in block"
//!auto]
    self.tx_count_this_block += 1
//count]
//[volume
    if amount > MAX_VOLUME - self.volume_this_block:
//[auto
        self._break("Volume threshold exceeded")
        return False
//auto]
//[!auto
        raise "Volume threshold exceeded"
//!auto]
    self.volume_this_block += amount
//volume]
    log Executed(msg.sender, to, amount)
    raw_call(to, b"", value=amount)
    return True
