# @version ^0.3.10
# @title __NAME__
# @notice The solvers of a network: who they are, what they ask for an intent, how they did
# @dev The registry admits solvers. The settlement opens intents, chooses among the offers and
# says what became of them; reputation follows that and nothing else

enum IntentStatus:
    OPEN
    MATCHED
    SUCCEEDED
    FAILED
    WITHDRAWN

struct Solver:
    solver_address: address
    reputation: uint256
    total_intents: uint256
    successful_intents: uint256
    active: bool

struct Intent:
    status: IntentStatus
    solver: address
    fee: uint256
    offers_until: uint256
    reveals_until: uint256

FIRST_REPUTATION: public(constant(uint256)) = 100
REWARD: public(constant(uint256)) = 10
PENALTY: public(constant(uint256)) = 20

solvers: public(HashMap[address, Solver])
intents: public(HashMap[bytes32, Intent])
# What a solver asks for an intent, in wei plus 1; 0 without an offer
offers: public(HashMap[bytes32, HashMap[address, uint256]])
//[sealed
# Hashes of offers that nobody can read yet
sealed_offers: public(HashMap[bytes32, HashMap[address, bytes32]])
//sealed]
# Wei that accounts can withdraw
credits: public(HashMap[address, uint256])
//[chains
# Hashes of the names of the chains that intents can be for
supported_chain: public(HashMap[bytes32, bool])
//chains]
# Admits and removes solvers
registry: public(address)
# Opens intents, chooses their solvers and says what became of them
settlement: public(address)

event SolverRegistered:
    solver: indexed(address)

event SolverDeactivated:
    solver: indexed(address)

event IntentOpened:
    intent_id: indexed(bytes32)
    chain_name: String[64]
    offers_until: uint256
//[sealed

event OfferSealed:
    intent_id: indexed(bytes32)
    solver: indexed(address)
    sealed_offer: bytes32
//sealed]

event OfferMade:
    intent_id: indexed(bytes32)
    solver: indexed(address)
    fee: uint256

event IntentMatched:
    intent_id: indexed(bytes32)
    solver: indexed(address)
    fee: uint256

event IntentSettled:
    intent_id: indexed(bytes32)
    solver: indexed(address)
    success: bool

event IntentWithdrawn:
    intent_id: indexed(bytes32)

@external
def __init__(__PARAMETERS__):
    self.registry = __REGISTRY__
    self.settlement = __SETTLEMENT__
    assert self.registry != empty(address) and self.settlement != empty(address), "Address required"
__CHAINS__
@external
def register_solver(solver: address):
    """Admit a solver. One that comes back keeps its reputation"""
    assert msg.sender == self.registry, "Only the registry"
    assert solver != empty(address), "Solver required"
    assert not self.solvers[solver].active, "Already registered"
    if self.solvers[solver].solver_address == empty(address):
        self.solvers[solver].solver_address = solver
        self.solvers[solver].reputation = FIRST_REPUTATION
    self.solvers[solver].active = True
    log SolverRegistered(solver)

@external
def deactivate_solver(solver: address):
    """Stop taking offers of a solver; a solver can stop by itself"""
    assert msg.sender == self.registry or msg.sender == solver, "Not authorized"
    assert self.solvers[solver].active, "Not registered"
    self.solvers[solver].active = False
    log SolverDeactivated(solver)

@external
def open_intent(intent_id: bytes32, chain_name: String[64], offer_seconds: uint256):
    """Ask the solvers for offers, for some seconds; sealed ones are revealed in the same time again"""
    assert msg.sender == self.settlement, "Only the settlement"
    assert self.intents[intent_id].offers_until == 0, "Intent known"
    assert offer_seconds > 0 and offer_seconds <= 2592000, "Invalid period"
//[chains
    assert self.supported_chain[keccak256(chain_name)], "Chain not supported"
//chains]
    until: uint256 = block.timestamp + offer_seconds
    self.intents[intent_id].status = IntentStatus.OPEN
    self.intents[intent_id].offers_until = until
//[sealed
    self.intents[intent_id].reveals_until = until + offer_seconds
//sealed]
//[!sealed
    self.intents[intent_id].reveals_until = until
//!sealed]
    log IntentOpened(intent_id, chain_name, until)

@internal
def _offer(intent_id: bytes32, solver: address, fee: uint256):
    assert fee < max_value(uint256), "Fee too high"
    self.offers[intent_id][solver] = fee + 1
    log OfferMade(intent_id, solver, fee)

//[sealed
@external
def seal_offer(intent_id: bytes32, sealed_offer: bytes32):
    """
    Make an offer that others cannot read, and so not undercut: the keccak256 of
    abi.encode(chain id, this contract, intent_id, solver, fee, salt)
    """
    assert self.solvers[msg.sender].active, "Solver not active"
    assert self.intents[intent_id].status == IntentStatus.OPEN, "Intent not open"
    assert block.timestamp <= self.intents[intent_id].offers_until, "Too late"
    assert sealed_offer != empty(bytes32), "Empty offer"
    self.sealed_offers[intent_id][msg.sender] = sealed_offer
    log OfferSealed(intent_id, msg.sender, sealed_offer)

@external
def reveal_offer(intent_id: bytes32, fee: uint256, salt: bytes32):
    """Open a sealed offer; what is not opened does not count"""
    assert self.intents[intent_id].status == IntentStatus.OPEN, "Intent not open"
    assert block.timestamp > self.intents[intent_id].offers_until, "Too early"
    assert block.timestamp <= self.intents[intent_id].reveals_until, "Too late"
    revealed: bytes32 = keccak256(_abi_encode(chain.id, self, intent_id, msg.sender, fee, salt))
    assert revealed == self.sealed_offers[intent_id][msg.sender], "Not what was sealed"
    self._offer(intent_id, msg.sender, fee)
//sealed]
//[!sealed
@external
def offer(intent_id: bytes32, fee: uint256):
    """Offer to carry out an intent for a fee in wei; replaces an earlier offer"""
    assert self.solvers[msg.sender].active, "Solver not active"
    assert self.intents[intent_id].status == IntentStatus.OPEN, "Intent not open"
    assert block.timestamp <= self.intents[intent_id].offers_until, "Too late"
    self._offer(intent_id, msg.sender, fee)
//!sealed]

@external
@payable
def match_intent(intent_id: bytes32, solver: address):
    """Give an intent to a solver that made an offer, and deposit the fee"""
    assert msg.sender == self.settlement, "Only the settlement"
    assert self.intents[intent_id].status == IntentStatus.OPEN, "Intent not open"
    assert block.timestamp > self.intents[intent_id].reveals_until, "Offers still open"
    assert self.solvers[solver].active, "Solver not active"
    asked: uint256 = self.offers[intent_id][solver]
    assert asked > 0, "No offer"
    assert msg.value == asked - 1, "Not the fee"
    self.intents[intent_id].status = IntentStatus.MATCHED
    self.intents[intent_id].solver = solver
    self.intents[intent_id].fee = msg.value
    self.solvers[solver].total_intents += 1
    log IntentMatched(intent_id, solver, msg.value)

@external
def settle_intent(intent_id: bytes32, success: bool):
    """Say what became of an intent, once"""
    assert msg.sender == self.settlement, "Only the settlement"
    assert self.intents[intent_id].status == IntentStatus.MATCHED, "Intent not matched"
    solver: address = self.intents[intent_id].solver
    fee: uint256 = self.intents[intent_id].fee
    if success:
        self.intents[intent_id].status = IntentStatus.SUCCEEDED
        self.solvers[solver].successful_intents += 1
        self.solvers[solver].reputation += REWARD
        self.credits[solver] += fee
    else:
        self.intents[intent_id].status = IntentStatus.FAILED
        if self.solvers[solver].reputation > PENALTY:
            self.solvers[solver].reputation -= PENALTY
        else:
            self.solvers[solver].reputation = 0
        self.credits[self.settlement] += fee
    log IntentSettled(intent_id, solver, success)

@external
def withdraw_intent(intent_id: bytes32):
    """Take back an intent that no solver has"""
    assert msg.sender == self.settlement, "Only the settlement"
    assert self.intents[intent_id].status == IntentStatus.OPEN, "Intent not open"
    self.intents[intent_id].status = IntentStatus.WITHDRAWN
    log IntentWithdrawn(intent_id)

@external
def claim(to: address):
    """Withdraw fees that were earned or given back"""
    amount: uint256 = self.credits[msg.sender]
    assert amount > 0, "Nothing to claim"
    assert to != empty(address), "Recipient required"
    self.credits[msg.sender] = 0
    raw_call(to, b"", value=amount)

@external
@view
def get_solver_reputation(solver: address) -> uint256:
    return self.solvers[solver].reputation
