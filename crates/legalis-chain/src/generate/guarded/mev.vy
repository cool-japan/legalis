# @version ^0.3.10
"""
@title __NAME__
@notice Swaps tokens on an exchange with bounds that other transactions cannot move
//[feeds
@dev Trusts the router, the price feeds, and the owner, who names the feeds
//feeds]
//[!feeds
@dev Trusts the router. The bound is taken from the quote of the exchange itself, which a
     transaction right before this one can move: only `min_amount_out` protects the trader then
//!feeds]
"""

interface Router:
    def getAmountsOut(amount_in: uint256, path: DynArray[address, 2]) -> DynArray[uint256, 2]: view
    def swapExactTokensForTokens(amount_in: uint256, amount_out_min: uint256, path: DynArray[address, 2], to: address, deadline: uint256) -> DynArray[uint256, 2]: nonpayable

interface Token:
    def decimals() -> uint8: view
    def balanceOf(account: address) -> uint256: view
    def approve(spender: address, amount: uint256) -> bool: nonpayable
    def transferFrom(sender: address, recipient: address, amount: uint256) -> bool: nonpayable

//[feeds
interface PriceFeed:
    def decimals() -> uint8: view
    def latestRoundData() -> (uint80, int256, uint256, uint256, uint80): view

//feeds]
struct Order:
    token_in: address
    token_out: address
    amount_in: uint256
    min_amount_out: uint256
    deadline: uint256

event TradeExecuted:
    user: indexed(address)
    token_in: indexed(address)
    token_out: indexed(address)
    amount_in: uint256
    amount_out: uint256
    fair_amount_out: uint256

event OwnershipTransferred:
    previous_owner: indexed(address)
    new_owner: indexed(address)

//[feeds
event FeedSet:
    token: indexed(address)
    feed: address

//feeds]
//[commit
event CommitmentMade:
    user: indexed(address)
    commitment: bytes32
    block_number: uint256

event CommitmentRevealed:
    user: indexed(address)
    commitment: bytes32

struct Commitment:
    commitment: bytes32
    block_number: uint256

# Blocks between a commitment and its order
MIN_BLOCK_DELAY: public(constant(uint256)) = __DELAY__
//commit]
# How far below the fair amount `min_amount_out` may be, in 1/10000
MAX_SLIPPAGE_BPS: public(constant(uint256)) = __SLIPPAGE__

router: public(immutable(address))
owner: public(address)
pending_owner: public(address)
//[feeds
# Age in seconds from which a price is refused
max_price_age: public(immutable(uint256))
# The price of each token, all in the same currency
feed_of: public(HashMap[address, address])
//feeds]
//[sandwich
last_trade_block: public(HashMap[address, uint256])
//sandwich]
//[commit
commitments: public(HashMap[address, Commitment])
//commit]

@external
def __init__(exchange: address__AGE__):
    assert exchange.is_contract, "Router has no code"
    router = exchange
    self.owner = msg.sender
//[feeds
    assert price_age > 0, "Invalid price age"
    max_price_age = price_age
//feeds]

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

@internal
@pure
def _least(amount: uint256) -> uint256:
    # The least of an amount that the slippage leaves, rounded up
    return (amount * (10000 - MAX_SLIPPAGE_BPS) + 9999) / 10000

//[quote
@internal
@view
def _quote(token_in: address, token_out: address, amount_in: uint256) -> uint256:
    amounts: DynArray[uint256, 2] = Router(router).getAmountsOut(amount_in, [token_in, token_out])
    return amounts[1]

//quote]
//[feeds
@external
def set_feed(token: address, feed: address):
    """
    @notice Name the price feed of a token; zero ends its support
    """
    assert msg.sender == self.owner, "Not owner"
    assert feed == empty(address) or PriceFeed(feed).decimals() <= 18, "Unsupported decimals"
    self.feed_of[token] = feed
    log FeedSet(token, feed)

@internal
@view
def _price(token: address) -> uint256:
    # The price of one token with 18 decimals
    feed: address = self.feed_of[token]
    assert feed != empty(address), "No price feed"
    round_id: uint80 = 0
    answer: int256 = 0
    started_at: uint256 = 0
    updated_at: uint256 = 0
    answered_in: uint80 = 0
    (round_id, answer, started_at, updated_at, answered_in) = PriceFeed(feed).latestRoundData()
    assert answer > 0, "Invalid price"
    assert updated_at <= block.timestamp and block.timestamp - updated_at <= max_price_age, "Stale price"
    return convert(answer, uint256) * 10 ** convert(18 - PriceFeed(feed).decimals(), uint256)

@internal
@view
def _feed_amount(token_in: address, token_out: address, amount_in: uint256) -> uint256:
    worth: uint256 = amount_in * self._price(token_in) / 10 ** convert(Token(token_in).decimals(), uint256)
    return worth * 10 ** convert(Token(token_out).decimals(), uint256) / self._price(token_out)

//feeds]
@internal
@view
def _fair_amount_out(token_in: address, token_out: address, amount_in: uint256) -> uint256:
//[fair
    return self._feed_amount(token_in, token_out, amount_in)
//fair]
//[!fair
    return self._quote(token_in, token_out, amount_in)
//!fair]

@external
@view
def fair_amount_out(token_in: address, token_out: address, amount_in: uint256) -> uint256:
    """
    @notice What the order is worth in the other token
//[fair
            by the price feeds
//fair]
//[!fair
            by the quote of the exchange
//!fair]
    """
    return self._fair_amount_out(token_in, token_out, amount_in)

@internal
def _execute_swap(trader: address, order: Order) -> uint256:
    assert block.timestamp <= order.deadline, "Deadline expired"
    assert order.amount_in > 0 and order.min_amount_out > 0, "Invalid amount"
    assert order.token_in != order.token_out, "Same token"
//[sandwich
    assert self.last_trade_block[trader] != block.number, "Same-block trade prevented"
    self.last_trade_block[trader] = block.number
    # The first half of a sandwich moves the price of the exchange away from the market
    market: uint256 = self._feed_amount(order.token_in, order.token_out, order.amount_in)
    assert self._quote(order.token_in, order.token_out, order.amount_in) >= self._least(market), "Exchange price off the market"
//sandwich]
    fair: uint256 = self._fair_amount_out(order.token_in, order.token_out, order.amount_in)
    assert order.min_amount_out >= self._least(fair), "Slippage too high"

    held: uint256 = Token(order.token_in).balanceOf(self)
    assert Token(order.token_in).transferFrom(trader, self, order.amount_in, default_return_value=True), "Transfer failed"
    assert Token(order.token_in).balanceOf(self) == held + order.amount_in, "The token kept a part"
    before: uint256 = Token(order.token_out).balanceOf(trader)
    assert Token(order.token_in).approve(router, order.amount_in, default_return_value=True), "Approval failed"
    Router(router).swapExactTokensForTokens(order.amount_in, order.min_amount_out, [order.token_in, order.token_out], trader, order.deadline)
    assert Token(order.token_in).approve(router, 0, default_return_value=True), "Approval failed"
    assert Token(order.token_in).balanceOf(self) == held, "The router did not take the amount"
    # What arrived counts, not what the router says
    amount_out: uint256 = Token(order.token_out).balanceOf(trader) - before
    assert amount_out >= order.min_amount_out, "Insufficient output"
    log TradeExecuted(trader, order.token_in, order.token_out, order.amount_in, amount_out, fair)
    return amount_out

//[commit
@external
def commit(commitment: bytes32):
    """
    @notice Announce an order without showing it. A new commitment replaces the old one.
    @param commitment The result of `commitment_of`; compute it off the chain
    """
    assert commitment != empty(bytes32), "Empty commitment"
    self.commitments[msg.sender] = Commitment({commitment: commitment, block_number: block.number})
    log CommitmentMade(msg.sender, commitment, block.number)

@internal
@view
def _commitment_of(trader: address, order: Order, salt: bytes32) -> bytes32:
    return keccak256(_abi_encode(chain.id, self, trader, order, salt))

@external
@view
def commitment_of(trader: address, order: Order, salt: bytes32) -> bytes32:
    """
    @notice What the trader commits to
    @dev Calling it over a public node shows the order to that node. The salt has to be random.
    """
    return self._commitment_of(trader, order, salt)

@external
@nonreentrant("lock")
def reveal(order: Order, salt: bytes32) -> uint256:
    """
    @notice Carry out the order that was committed to
    """
    made: Commitment = self.commitments[msg.sender]
    assert made.commitment != empty(bytes32), "No commitment found"
    assert block.number >= made.block_number + MIN_BLOCK_DELAY, "Block delay not met"
    assert made.commitment == self._commitment_of(msg.sender, order, salt), "Invalid reveal"
    self.commitments[msg.sender] = empty(Commitment)
    log CommitmentRevealed(msg.sender, made.commitment)
    return self._execute_swap(msg.sender, order)
//commit]
//[!commit
@external
@nonreentrant("lock")
def swap(order: Order) -> uint256:
    """
    @notice Swap `amount_in` of a token, which the caller has approved, for another
    """
    return self._execute_swap(msg.sender, order)
//!commit]
