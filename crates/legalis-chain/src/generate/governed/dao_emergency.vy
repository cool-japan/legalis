
@external
def execute_emergency_action(target: address, data: Bytes[4096]):
    """Make a call without a vote in emergency mode"""
    assert msg.sender == self.guardian, "Not authorized"
    assert self.emergency_mode, "Not in emergency mode"
    assert target != self and target.is_contract, "Invalid target"
    raw_call(target, data)
    log EmergencyActionExecuted(target, msg.sender, block.timestamp)

@external
def enable_emergency_mode():
    assert msg.sender == self.guardian, "Not authorized"
    self.emergency_mode = True
    log EmergencyModeEnabled(block.timestamp)

@external
def disable_emergency_mode():
    assert msg.sender == self.guardian, "Not authorized"
    self.emergency_mode = False
    log EmergencyModeDisabled(block.timestamp)

@external
def set_guardian(new_guardian: address):
    """Name another guardian by a vote; the zero address ends all emergency actions"""
    assert msg.sender == self, "Not authorized"
    self.guardian = new_guardian
    self.emergency_mode = False
    log GuardianSet(new_guardian)
