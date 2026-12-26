# @version ^0.3.0
# @title __NAME__
# @notice A parameter that adapts itself: __RULE__
# @dev Between two adaptations pass at least UPDATE_FREQUENCY blocks
__INTERFACE__
struct ParameterHistory:
    value: uint256
    block_number: uint256
    timestamp: uint256

parameter_name: public(String[64])
INITIAL_VALUE: public(constant(uint256)) = __INITIAL__
MIN_VALUE: public(constant(uint256)) = __MINIMUM__
MAX_VALUE: public(constant(uint256)) = __MAXIMUM__
UPDATE_FREQUENCY: public(constant(uint256)) = __FREQUENCY__

current_value: public(uint256)
last_update_block: public(uint256)
history: public(HashMap[uint256, ParameterHistory])
history_length: public(uint256)
__STATE__
event ParameterUpdated:
    old_value: uint256
    new_value: uint256
    block_number: uint256

@external
def __init__(__PARAMETERS__):
__SETUP__    self.parameter_name = "__PARAMETER__"
    self.current_value = INITIAL_VALUE
    self.last_update_block = block.number
    self.history[0] = ParameterHistory({
        value: INITIAL_VALUE, block_number: block.number, timestamp: block.timestamp
    })
    self.history_length = 1
__FUNCTIONS__
@internal
@view
def _calculate_adaptation() -> uint256:
    value: uint256 = 0
__CALCULATION__    return min(max(value, MIN_VALUE), MAX_VALUE)

@external
@view
def calculate_adaptation() -> uint256:
    """The value that an adaptation would give now, within the limits"""
    return self._calculate_adaptation()

@external
@view
def can_update() -> bool:
    """Whether an adaptation is due"""
    return block.number >= self.last_update_block + UPDATE_FREQUENCY

@external
def adapt_parameter():
    """Adapt the parameter; anyone can call this when it is due"""
    assert block.number >= self.last_update_block + UPDATE_FREQUENCY, "Too soon"
    adapted: uint256 = self._calculate_adaptation()
    self.last_update_block = block.number
__RESET__    if adapted != self.current_value:
        log ParameterUpdated(self.current_value, adapted, block.number)
        self.current_value = adapted
        self.history[self.history_length] = ParameterHistory({
            value: adapted, block_number: block.number, timestamp: block.timestamp
        })
        self.history_length += 1
