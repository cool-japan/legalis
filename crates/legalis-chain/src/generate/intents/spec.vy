# @version ^0.3.10
# @title __NAME__
# @notice __OUTCOME__
# @dev An intent: a solver brings the outcome about, and is paid when it is there.
# __STRATEGY__
__NOTES__
__SOLVER__
//[twap
interface Token:
    def balanceOf(account: address) -> uint256: view
    def decimals() -> uint8: view

# An average price, as ContractGenerator::generate_twap_oracle writes it
interface AveragePrice:
    def decimals() -> uint8: view
    def getTwap() -> uint256: view

//twap]
enum IntentStatus:
    PENDING
    COMPLETED
    CANCELLED

struct Intent:
    id: String[64]
    outcome: String[256]
    deadline: uint256
    status: IntentStatus
    solver: address
    solver_fee: uint256

intent: public(Intent)
owner: public(immutable(address))
# The name of the intent for solvers
intent_id: public(immutable(bytes32))
# Most that a solver is paid, in basis points of the ether it is given
MAX_FEE_BPS: public(constant(uint256)) = __FEE_BPS__
//[gas
# Most gas for the solver
MAX_GAS: public(constant(uint256)) = __MAX_GAS__
//gas]
//[output
# Least wei that the solver has to send here
MIN_OUTPUT: public(constant(uint256)) = __MIN_OUTPUT__
//output]

event IntentCreated:
    id: String[64]
    outcome: String[256]
    deadline: uint256

event IntentCompleted:
    id: String[64]
    solver: indexed(address)
    fee: uint256
    timestamp: uint256

event IntentCancelled:
    id: String[64]
//[missed

event ConstraintMissed:
    constraint: String[16]
    amount: uint256
//missed]
//[twap

token: public(immutable(address))
average: public(immutable(address))
SCALE: immutable(uint256)
UNIT: immutable(uint256)
# How far below the average price a solver may stay, in basis points
MAX_SLIPPAGE_BPS: public(constant(uint256)) = __SLIPPAGE__
//twap]
//[commit

# Blocks after the commitment in which it can be revealed
REVEAL_WINDOW: public(constant(uint256)) = 200
commitment: public(bytes32)
committed_at: public(uint256)

event IntentCommitted:
    commitment: bytes32
//commit]
//[relay

# Who hands in the orders; the owner gives them to nobody else
private_relay: public(address)
# The nonce of the next order
order_nonce: public(uint256)
EXECUTION_TYPEHASH: public(constant(bytes32)) = keccak256("Execution(address solver,uint256 value,uint256 fee,bytes instructions,uint256 nonce,uint256 deadline)")

event RelaySet:
    relay: indexed(address)
//relay]
//[threshold

# Key holders that have to release their share before the execution
key_threshold: public(immutable(uint256))
is_key_holder: public(HashMap[address, bool])
# Number of the current ciphertext
round: public(uint256)
ciphertext: public(Bytes[8192])
# What commitment_of gives for the plaintext
commitment: public(bytes32)
encrypted_at: public(uint256)
released_shares: public(uint256)
has_released: public(HashMap[uint256, HashMap[address, bool]])

event IntentEncrypted:
    round: indexed(uint256)
    ciphertext: Bytes[8192]
    commitment: bytes32

event ShareReleased:
    round: indexed(uint256)
    key_holder: indexed(address)
    share: Bytes[1024]
//threshold]
//[auction

struct Bid:
    bidder: address
    solver: address
    fee: uint256
    instructions: Bytes[4096]
    spent: bool

# Blocks in which bids are taken; their order in them does not count
AUCTION_BLOCKS: public(constant(uint256)) = 50
# Blocks after the auction before bidders can have it closed
SETTLEMENT_BLOCKS: public(constant(uint256)) = 7200
MAX_BIDS: constant(uint256) = 32
# Gas that a solver gets
SOLVER_GAS: public(constant(uint256)) = __SOLVER_GAS__
# With what surrounds the call of the solver
EXECUTION_GAS: constant(uint256) = SOLVER_GAS + SOLVER_GAS / 32 + 800000

auction_count: public(uint256)
# Last block of the current auction, 0 without one
auction_end: public(uint256)
auction_value: public(uint256)
# What a bidder deposits, and loses when its solver fails
bond: public(uint256)
bids: DynArray[Bid, MAX_BIDS]
# Ether that accounts can withdraw
refunds: public(HashMap[address, uint256])
owed: uint256

event AuctionStarted:
    auction: indexed(uint256)
    amount: uint256
    bond: uint256
    last_block: uint256

event BidMade:
    auction: indexed(uint256)
    bidder: indexed(address)
    solver: address
    fee: uint256

event BidFailed:
    auction: indexed(uint256)
    bidder: indexed(address)

event AuctionClosed:
    auction: indexed(uint256)
//auction]

@external
@payable
def __init__(__PARAMETERS__):
    """State the intent. The ether for it comes along or later"""
    owner = msg.sender
    intent_id = keccak256(_abi_encode(chain.id, self, keccak256("__ID__")))
    self.intent = Intent({
        id: "__ID__",
        outcome: "__OUTCOME_TEXT__",
        deadline: __DEADLINE__,
        status: IntentStatus.PENDING,
        solver: empty(address),
        solver_fee: 0
    })
//[relay
    assert relay != empty(address), "Relay required"
    self.private_relay = relay
//relay]
//[threshold
    assert threshold > 0 and threshold <= len(key_holders), "Invalid threshold"
    for holder in key_holders:
        assert holder != empty(address) and not self.is_key_holder[holder], "Invalid key holder"
        self.is_key_holder[holder] = True
    key_threshold = threshold
//threshold]
//[twap
    assert output_token.is_contract, "Not a token"
    assert average_price.is_contract, "Not a price"
    token = output_token
    average = average_price
    # Units of the token per wei, times the units of the price
    SCALE = 10 ** (18 + convert(AveragePrice(average_price).decimals(), uint256))
    UNIT = 10 ** convert(Token(output_token).decimals(), uint256)
//twap]
    log IntentCreated(self.intent.id, self.intent.outcome, self.intent.deadline)

@external
@payable
def __default__():
    pass

@internal
@view
def _preconditions() -> bool:
__PRECONDITIONS__    return True

@internal
@view
def _postconditions() -> bool:
__POSTCONDITIONS__    return True

@external
@view
def check_preconditions() -> bool:
    """Whether all preconditions hold now"""
    return self._preconditions()

@external
@view
def check_postconditions() -> bool:
    """Whether all postconditions hold now"""
    return self._postconditions()

@internal
@view
def _available() -> uint256:
//[auction
    return self.balance - self.owed
//auction]
//[!auction
    return self.balance
//!auction]

@internal
@view
def _require_ready(amount: uint256, fee: uint256):
    assert self.intent.status == IntentStatus.PENDING, "Intent not pending"
    assert block.timestamp <= self.intent.deadline, "Intent expired"
    assert fee <= amount * MAX_FEE_BPS / 10000, "Fee too high"
    assert self._available() >= amount + fee, "Not enough ether"
    assert self._preconditions(), "Preconditions not met"
//[post
    # Nobody is paid for what is there already.
    assert not self._postconditions(), "Outcome already there"
//post]

@internal
def _send(to: address, amount: uint256):
    if amount > 0:
        raw_call(to, b"", value=amount)

@internal
def _execute(solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096]):
    self._require_ready(amount, fee)
    assert solver.is_contract, "Solver has no code"
    self.intent.status = IntentStatus.COMPLETED
    self.intent.solver = solver
    self.intent.solver_fee = fee
//[measured
    rest: uint256 = self.balance - amount
//measured]
//[soft_gas
    gas_before: uint256 = msg.gas
//soft_gas]
    IntentSolver(solver).solve(intent_id, instructions, value=amount__GAS__)
//[soft_gas
    gas_used: uint256 = gas_before - msg.gas
    if gas_used > MAX_GAS:
        log ConstraintMissed("MaxGasCost", gas_used)
//soft_gas]
//[measured
    output: uint256 = self.balance - rest
//measured]
//[hard_output
    assert output >= MIN_OUTPUT, "Output too small"
//hard_output]
//[soft_output
    if output < MIN_OUTPUT:
        log ConstraintMissed("MinOutput", output)
//soft_output]
    self._send(solver, fee)
    assert self._postconditions(), "Postconditions not met"
    log IntentCompleted(self.intent.id, solver, fee, block.timestamp)
//[twap

@internal
@view
def _least_output(amount: uint256) -> uint256:
    price: uint256 = AveragePrice(average).getTwap()
    assert price > 0, "No price"
    fair: uint256 = (amount * UNIT * price + SCALE - 1) / SCALE
    least: uint256 = (fair * (10000 - MAX_SLIPPAGE_BPS) + 9999) / 10000
    assert least > 0, "Nothing to convert"
    return least

@external
@view
def least_output(amount: uint256) -> uint256:
    """Least units of the token for an amount of wei"""
    return self._least_output(amount)

@external
@nonreentrant("intent")
def withdraw_token():
    """Take the tokens that were delivered"""
    assert msg.sender == owner, "Not authorized"
    amount: uint256 = Token(token).balanceOf(self)
    # Some tokens return nothing.
    answer: Bytes[32] = raw_call(
        token,
        _abi_encode(owner, amount, method_id=method_id("transfer(address,uint256)")),
        max_outsize=32
    )
    if len(answer) > 0:
        assert convert(answer, bool), "Transfer failed"
//twap]
//[plain

@external
@nonreentrant("intent")
def execute_intent(solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096]):
    """Have a solver bring about the outcome, with an amount of wei, for a fee in wei"""
    assert msg.sender == owner, "Not authorized"
//[twap
    least: uint256 = self._least_output(amount)
    held: uint256 = Token(token).balanceOf(self)
//twap]
    self._execute(solver, amount, fee, instructions)
//[twap
    assert Token(token).balanceOf(self) >= held + least, "Worse than the average price"
//twap]
//plain]
//[committed

@internal
@view
def _commitment_of(sender: address, solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096], salt: bytes32) -> bytes32:
    return keccak256(_abi_encode(chain.id, self, sender, solver, amount, fee, keccak256(instructions), salt))

@external
@view
def commitment_of(sender: address, solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096], salt: bytes32) -> bytes32:
    """The commitment of an execution. Calculate it off-chain: a node that is asked learns what it hides"""
    return self._commitment_of(sender, solver, amount, fee, instructions, salt)
//committed]
//[commit

@external
def commit_intent(new_commitment: bytes32):
    """Commit to an execution without telling which; replaces an earlier commitment"""
    assert msg.sender == owner, "Not authorized"
    assert self.intent.status == IntentStatus.PENDING, "Intent not pending"
    assert new_commitment != empty(bytes32), "Empty commitment"
    self.commitment = new_commitment
    self.committed_at = block.number
    log IntentCommitted(new_commitment)

@external
@nonreentrant("intent")
def reveal_intent(solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096], salt: bytes32):
    """Reveal the committed execution, and have it done"""
    assert msg.sender == owner, "Not authorized"
    assert self.commitment != empty(bytes32), "No commitment"
    assert block.number > self.committed_at, "Too early"
    assert block.number <= self.committed_at + REVEAL_WINDOW, "Too late"
    revealed: bytes32 = self._commitment_of(msg.sender, solver, amount, fee, instructions, salt)
    assert revealed == self.commitment, "Not what was committed"
    self.commitment = empty(bytes32)
    self._execute(solver, amount, fee, instructions)
//commit]
//[relay

@internal
@view
def _domain_separator() -> bytes32:
    return keccak256(_abi_encode(
        keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"),
        keccak256("__NAME__"),
        keccak256("1"),
        chain.id,
        self
    ))

@external
@view
def domain_separator() -> bytes32:
    """The EIP-712 domain separator"""
    return self._domain_separator()

@external
def set_relay(relay: address):
    """Name another relay"""
    assert msg.sender == owner, "Not authorized"
    assert relay != empty(address), "Relay required"
    self.private_relay = relay
    log RelaySet(relay)

@external
@nonreentrant("intent")
def execute_order(solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096], deadline: uint256, v: uint8, r: bytes32, s: bytes32):
    """Execute what the owner signed and gave to the relay"""
    assert msg.sender == self.private_relay, "Use the private relay"
    assert block.timestamp <= deadline, "Order expired"
    statement: bytes32 = keccak256(_abi_encode(
        EXECUTION_TYPEHASH, solver, amount, fee, keccak256(instructions), self.order_nonce, deadline
    ))
    digest: bytes32 = keccak256(concat(b"\x19\x01", self._domain_separator(), statement))
    # Of the two signatures (r, s) and (r, -s) only the lower one is accepted.
    assert convert(s, uint256) <= 57896044618658097711785492504343953926418782139537452191302581570759080747168, "Not signed"
    assert ecrecover(digest, v, r, s) == owner, "Not signed"
    self.order_nonce += 1
    self._execute(solver, amount, fee, instructions)
//relay]
//[threshold

@external
def submit_encrypted_intent(encrypted: Bytes[8192], new_commitment: bytes32):
    """
    Submit an execution that nobody can read yet; replaces an earlier one.
    It is encrypted off-chain for the key holders; the commitment is that of the plaintext
    """
    assert msg.sender == owner, "Not authorized"
    assert self.intent.status == IntentStatus.PENDING, "Intent not pending"
    assert len(encrypted) > 0, "Invalid ciphertext"
    assert new_commitment != empty(bytes32), "Empty commitment"
    self.round += 1
    self.ciphertext = encrypted
    self.commitment = new_commitment
    self.encrypted_at = block.number
    self.released_shares = 0
    log IntentEncrypted(self.round, encrypted, new_commitment)

@external
def release_share(of_round: uint256, share: Bytes[1024]):
    """
    Publish a share of the decryption, now that the ciphertext is in the chain.
    The share is used off-chain; a wrong one shows when it does not decrypt
    """
    assert self.is_key_holder[msg.sender], "Not a key holder"
    assert of_round == self.round and self.commitment != empty(bytes32), "Not the current round"
    assert block.number > self.encrypted_at, "Too early"
    assert not self.has_released[of_round][msg.sender], "Already released"
    self.has_released[of_round][msg.sender] = True
    self.released_shares += 1
    log ShareReleased(of_round, msg.sender, share)

@external
@nonreentrant("intent")
def execute_decrypted(solver: address, amount: uint256, fee: uint256, instructions: Bytes[4096], salt: bytes32):
    """Execute what was decrypted. Anybody may: only the plaintext fits the commitment"""
    assert self.commitment != empty(bytes32), "Nothing submitted"
    assert self.released_shares >= key_threshold, "Too few shares"
    revealed: bytes32 = self._commitment_of(owner, solver, amount, fee, instructions, salt)
    assert revealed == self.commitment, "Not what was encrypted"
    self.commitment = empty(bytes32)
    self._execute(solver, amount, fee, instructions)
//threshold]
//[auction

@internal
@view
def _before(a: uint256, b: uint256) -> bool:
    """
    Whether bid a is served before bid b: the lower fee, and between equal ones a lot that
    does not depend on who came first
    """
    fee_a: uint256 = self.bids[a].fee
    fee_b: uint256 = self.bids[b].fee
    if fee_a != fee_b:
        return fee_a < fee_b
    lot_a: bytes32 = keccak256(_abi_encode(self.auction_count, self.bids[a].bidder))
    lot_b: bytes32 = keccak256(_abi_encode(self.auction_count, self.bids[b].bidder))
    return convert(lot_a, uint256) < convert(lot_b, uint256)

@internal
def _close_auction():
    count: uint256 = len(self.bids)
    for i in range(MAX_BIDS):
        if i >= count:
            break
        if not self.bids[i].spent:
            self.refunds[self.bids[i].bidder] += self.bond
    self.bids = []
    self.auction_end = 0
    log AuctionClosed(self.auction_count)

@external
def start_auction(amount: uint256, new_bond: uint256):
    """Let solvers bid for the execution, each with a deposit of new_bond wei"""
    assert msg.sender == owner, "Not authorized"
    assert self.intent.status == IntentStatus.PENDING, "Intent not pending"
    assert self.auction_end == 0, "Auction running"
    assert new_bond > 0, "Bond required"
    self.auction_count += 1
    self.auction_end = block.number + AUCTION_BLOCKS
    self.auction_value = amount
    self.bond = new_bond
    log AuctionStarted(self.auction_count, amount, new_bond, self.auction_end)

@external
@payable
def submit_bid(solver: address, fee: uint256, instructions: Bytes[4096]):
    """Offer to have the outcome brought about. When there are too many bids, a lower one replaces the highest"""
    assert self.auction_end != 0 and block.number <= self.auction_end, "No auction"
    assert msg.value == self.bond, "Wrong bond"
    assert fee <= self.auction_value * MAX_FEE_BPS / 10000, "Fee too high"
    assert solver.is_contract, "Solver has no code"
    count: uint256 = len(self.bids)
    highest: uint256 = 0
    for i in range(MAX_BIDS):
        if i >= count:
            break
        assert self.bids[i].bidder != msg.sender, "One bid each"
        if self._before(highest, i):
            highest = i
    self.owed += self.bond
    entry: Bid = Bid({bidder: msg.sender, solver: solver, fee: fee, instructions: instructions, spent: False})
    if count < MAX_BIDS:
        self.bids.append(entry)
    else:
        assert fee < self.bids[highest].fee, "Not a better bid"
        self.refunds[self.bids[highest].bidder] += self.bond
        self.bids[highest] = entry
    log BidMade(self.auction_count, msg.sender, solver, fee)

@external
@nonreentrant("intent")
def settle_auction():
    """
    Execute the lowest bid. Anybody may, once the auction is over. When its solver fails, its
    bond goes to the owner, and the next call tries the next bid
    """
    assert self.auction_end != 0 and block.number > self.auction_end, "Auction not over"
    count: uint256 = len(self.bids)
    best: uint256 = count
    for i in range(MAX_BIDS):
        if i >= count:
            break
        if not self.bids[i].spent:
            if best == count:
                best = i
            elif self._before(i, best):
                best = i
    if best == count:
        self._close_auction()
        return
    # What is not the fault of the solver must not cost its bond.
    self._require_ready(self.auction_value, self.bids[best].fee)
    assert msg.gas > EXECUTION_GAS + EXECUTION_GAS / 32 + 100000, "More gas needed"
    self.bids[best].spent = True
    bidder: address = self.bids[best].bidder
    done: bool = raw_call(
        self,
        _abi_encode(best, method_id=method_id("execute_bid(uint256)")),
        gas=EXECUTION_GAS,
        revert_on_failure=False
    )
    if done:
        self.refunds[bidder] += self.bond
        self._close_auction()
    else:
        self.refunds[owner] += self.bond
        log BidFailed(self.auction_count, bidder)

@external
def execute_bid(index: uint256):
    """The call that settle_auction can catch"""
    assert msg.sender == self, "Internal only"
    self._execute(self.bids[index].solver, self.auction_value, self.bids[index].fee, self.bids[index].instructions)

@external
@nonreentrant("intent")
def close_auction():
    """Give the bonds back when the auction was not settled in time"""
    assert self.auction_end != 0 and block.number > self.auction_end + SETTLEMENT_BLOCKS, "Can still be settled"
    self._close_auction()

@external
@nonreentrant("intent")
def claim_refund():
    """Withdraw a bond that was given back"""
    amount: uint256 = self.refunds[msg.sender]
    assert amount > 0, "Nothing to claim"
    self.refunds[msg.sender] = 0
    self.owed -= amount
    self._send(msg.sender, amount)

@external
@view
def bid_count() -> uint256:
    return len(self.bids)
//auction]

@external
@nonreentrant("intent")
def cancel_intent():
    """Give up the intent, and take back the ether"""
    assert msg.sender == owner, "Not authorized"
    assert self.intent.status == IntentStatus.PENDING, "Cannot cancel"
//[auction
    assert self.auction_end == 0, "Auction running"
//auction]
    self.intent.status = IntentStatus.CANCELLED
    log IntentCancelled(self.intent.id)
    self._send(owner, self._available())

@external
@nonreentrant("intent")
def withdraw():
    """Take the ether that is left when the intent is completed or cancelled"""
    assert msg.sender == owner, "Not authorized"
    assert self.intent.status != IntentStatus.PENDING, "Intent pending"
    self._send(owner, self._available())
