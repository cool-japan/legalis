# @version ^0.3.0
# @title __NAME__
# @notice Takes questions to a model that runs off-chain and keeps the answers of its oracle
# @dev The contract trusts the oracle: it cannot tell whether the model gave the answer

struct InferenceRequest:
    requester: address
    inputs: DynArray[uint256, 32]
    timestamp: uint256
    fulfilled: bool
    result: Bytes[1024]

owner: public(immutable(address))
oracle_address: public(address)
model_id: public(String[64])
requests: public(HashMap[bytes32, InferenceRequest])
request_count: public(uint256)

event InferenceRequested:
    request_id: indexed(bytes32)
    requester: address
    inputs: DynArray[uint256, 32]

event InferenceFulfilled:
    request_id: indexed(bytes32)
    result: Bytes[1024]

event OracleUpdated:
    old_oracle: address
    new_oracle: address

@external
def __init__(__PARAMETERS__):
    first_oracle: address = __ORACLE__
    assert first_oracle != empty(address), "Oracle required"
    owner = msg.sender
    self.oracle_address = first_oracle
    self.model_id = "__MODEL__"

@external
def request_inference(inputs: DynArray[uint256, 32]) -> bytes32:
    request_id: bytes32 = keccak256(_abi_encode(chain.id, self, self.request_count))
    self.request_count += 1
    self.requests[request_id].requester = msg.sender
    self.requests[request_id].inputs = inputs
    self.requests[request_id].timestamp = block.timestamp
    log InferenceRequested(request_id, msg.sender, inputs)
    return request_id

@external
def fulfill_inference(request_id: bytes32, result: Bytes[1024]):
    """Store the answer to a request, once"""
    assert msg.sender == self.oracle_address, "Not oracle"
    assert self.requests[request_id].requester != empty(address), "Unknown request"
    assert not self.requests[request_id].fulfilled, "Already fulfilled"
    assert len(result) > 0, "Invalid result"
    self.requests[request_id].fulfilled = True
    self.requests[request_id].result = result
    log InferenceFulfilled(request_id, result)

@external
@view
def get_result(request_id: bytes32) -> Bytes[1024]:
    """The answer to a request that has one"""
    assert self.requests[request_id].fulfilled, "Not fulfilled"
    return self.requests[request_id].result

@external
def update_oracle(new_oracle: address):
    """Name another oracle"""
    assert msg.sender == owner, "Not authorized"
    assert new_oracle != empty(address), "Oracle required"
    log OracleUpdated(self.oracle_address, new_oracle)
    self.oracle_address = new_oracle
