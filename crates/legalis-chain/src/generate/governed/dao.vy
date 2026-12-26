# @version ^0.3.0
# @title __NAME__
# @notice Holders of a token decide on amendments of a statute and on calls of this contract
# @dev A vote weighs what the voter had when the proposal was made. Tokens bought or borrowed
# afterwards do not count, and none is locked.

# The part of ERC-5805 that this contract needs
interface Votes:
    def getPastVotes(account: address, timepoint: uint256) -> uint256: view
    def getPastTotalSupply(timepoint: uint256) -> uint256: view

struct Proposal:
    proposer: address
    target: address
    amount: uint256
    data: Bytes[4096]
    description: String[1024]
    for_votes: uint256
    against_votes: uint256
    start_block: uint256
    end_block: uint256
    eta: uint256
    executed: bool

statute_id: public(String[64])
# Blocks
voting_period: public(constant(uint256)) = __VOTING_PERIOD__
# Part of all votes, in percent, that has to be cast for a proposal
quorum_percentage: public(constant(uint256)) = __QUORUM__
# Part of the cast votes, in percent, that has to be for a proposal
approval_threshold: public(constant(uint256)) = __THRESHOLD__
# Blocks between two proposals of one account
proposal_cooldown: public(constant(uint256)) = __COOLDOWN__
# Seconds
timelock_delay: public(constant(uint256)) = __DELAY__

token: public(immutable(address))
proposals: public(HashMap[uint256, Proposal])
proposal_count: public(uint256)
has_voted: public(HashMap[uint256, HashMap[address, bool]])
# The block in which an account may make its next proposal
next_proposal_block: public(HashMap[address, uint256])
__EMERGENCY_STATE__
event ProposalCreated:
    proposal_id: indexed(uint256)
    proposer: indexed(address)
    target: address
    amount: uint256
    data: Bytes[4096]
    description: String[1024]

event Voted:
    proposal_id: indexed(uint256)
    voter: indexed(address)
    support: bool
    weight: uint256

event ProposalQueued:
    proposal_id: indexed(uint256)
    eta: uint256

event ProposalExecuted:
    proposal_id: indexed(uint256)
    execution_time: uint256

@external
def __init__(votes_token: address):
    """The token has the functions of ERC-5805 and counts time in blocks"""
    assert votes_token.is_contract, "The token is no contract"
    success: bool = False
    answer: Bytes[32] = b""
    success, answer = raw_call(
        votes_token, method_id("clock()"), max_outsize=32, is_static_call=True, revert_on_failure=False
    )
    # A token without a clock counts blocks
    if success and len(answer) == 32:
        assert convert(answer, uint256) == block.number, "The token must count blocks"
    token = votes_token
    self.statute_id = "__STATUTE__"
__EMERGENCY_SETUP__
@external
@payable
def __default__():
    """Takes ether that proposals can spend"""
    pass

@external
def create_proposal(target: address, amount: uint256, data: Bytes[4096], description: String[1024]) -> uint256:
    """
    Propose one call that this contract makes when the proposal passes, or, with the zero
    address as the target, only the text, such as an amendment
    """
    assert block.number >= self.next_proposal_block[msg.sender], "Cooldown"
    assert Votes(token).getPastVotes(msg.sender, block.number - 1) > 0, "No voting power"
    if target == empty(address):
        assert amount == 0 and len(data) == 0, "No target"
    else:
        assert len(data) == 0 or target.is_contract, "The target is no contract"

    proposal_id: uint256 = self.proposal_count
    self.proposal_count += 1
    self.next_proposal_block[msg.sender] = block.number + proposal_cooldown
    self.proposals[proposal_id] = Proposal({
        proposer: msg.sender,
        target: target,
        amount: amount,
        data: data,
        description: description,
        for_votes: 0,
        against_votes: 0,
        start_block: block.number,
        end_block: block.number + voting_period,
        eta: 0,
        executed: False
    })
    log ProposalCreated(proposal_id, msg.sender, target, amount, data, description)
    return proposal_id

@external
def vote(proposal_id: uint256, support: bool):
    """Vote from the block after the proposal until its last block"""
    assert proposal_id < self.proposal_count, "No such proposal"
    assert block.number > self.proposals[proposal_id].start_block, "Voting not begun"
    assert block.number <= self.proposals[proposal_id].end_block, "Voting ended"
    assert not self.has_voted[proposal_id][msg.sender], "Already voted"

    weight: uint256 = Votes(token).getPastVotes(msg.sender, self.proposals[proposal_id].start_block)
    assert weight > 0, "No voting power"
    self.has_voted[proposal_id][msg.sender] = True
    if support:
        self.proposals[proposal_id].for_votes += weight
    else:
        self.proposals[proposal_id].against_votes += weight
    log Voted(proposal_id, msg.sender, support, weight)

@external
def queue_proposal(proposal_id: uint256):
    """Start the delay of a proposal that passed; anyone can do so, once"""
    assert proposal_id < self.proposal_count, "No such proposal"
    assert block.number > self.proposals[proposal_id].end_block, "Voting not ended"
    assert self.proposals[proposal_id].eta == 0, "Already queued"

    for_votes: uint256 = self.proposals[proposal_id].for_votes
    cast: uint256 = for_votes + self.proposals[proposal_id].against_votes
    supply: uint256 = Votes(token).getPastTotalSupply(self.proposals[proposal_id].start_block)
    assert for_votes > 0 and for_votes * 100 >= supply * quorum_percentage, "Quorum not reached"
    assert for_votes * 100 >= cast * approval_threshold, "Below threshold"

    eta: uint256 = block.timestamp + timelock_delay
    self.proposals[proposal_id].eta = eta
    log ProposalQueued(proposal_id, eta)

@external
def execute_proposal(proposal_id: uint256):
    """
    Make the call of a queued proposal after the delay. Anyone can do so, once; when the call
    fails, nothing has happened and it can be tried again
    """
    eta: uint256 = self.proposals[proposal_id].eta
    assert eta != 0, "Not queued"
    assert block.timestamp >= eta, "Delay not over"
    assert not self.proposals[proposal_id].executed, "Already executed"

    self.proposals[proposal_id].executed = True
    target: address = self.proposals[proposal_id].target
    data: Bytes[4096] = self.proposals[proposal_id].data
    if target != empty(address):
        assert len(data) == 0 or target.is_contract, "The target is no contract"
        raw_call(target, data, value=self.proposals[proposal_id].amount)
    log ProposalExecuted(proposal_id, block.timestamp)
__EMERGENCY__
