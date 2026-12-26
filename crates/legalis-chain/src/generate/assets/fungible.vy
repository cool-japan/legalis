# @version ^0.3.7
# @title __NAME__
# @notice ERC-20 token

from vyper.interfaces import ERC20

implements: ERC20

event Transfer:
    sender: indexed(address)
    receiver: indexed(address)
    value: uint256

event Approval:
    owner: indexed(address)
    spender: indexed(address)
    value: uint256

name: public(constant(String[__NAME_LENGTH__])) = "__NAME__"
symbol: public(constant(String[__SYMBOL_LENGTH__])) = "__SYMBOL__"
decimals: public(constant(uint8)) = 18

totalSupply: public(uint256)
balanceOf: public(HashMap[address, uint256])
allowance: public(HashMap[address, HashMap[address, uint256]])
//[owned
owner: public(address)
//owned]
//[pausable
paused: public(bool)
//pausable]

@external
def __init__():
//[owned
    self.owner = msg.sender
//owned]
//[supply
    self.totalSupply = __SUPPLY__ * 10 ** 18
    self.balanceOf[msg.sender] = self.totalSupply
    log Transfer(empty(address), msg.sender, self.totalSupply)
//supply]

@internal
def _transfer(_from: address, _to: address, _value: uint256):
//[pausable
    assert not self.paused, "Token is paused"
//pausable]
    assert _to != empty(address), "Invalid recipient"
    self.balanceOf[_from] -= _value
    self.balanceOf[_to] += _value
    log Transfer(_from, _to, _value)

@external
def transfer(_to: address, _value: uint256) -> bool:
    self._transfer(msg.sender, _to, _value)
    return True

@external
def approve(_spender: address, _value: uint256) -> bool:
    self.allowance[msg.sender][_spender] = _value
    log Approval(msg.sender, _spender, _value)
    return True

@external
def transferFrom(_from: address, _to: address, _value: uint256) -> bool:
    self.allowance[_from][msg.sender] -= _value
    self._transfer(_from, _to, _value)
    return True
//[pausable

@external
def pause():
    assert msg.sender == self.owner, "Only owner"
    self.paused = True

@external
def unpause():
    assert msg.sender == self.owner, "Only owner"
    self.paused = False
//pausable]
//[mintable

@external
def mint(_to: address, _value: uint256):
    assert msg.sender == self.owner, "Only owner"
//[pausable
    assert not self.paused, "Token is paused"
//pausable]
    assert _to != empty(address), "Invalid recipient"
    self.totalSupply += _value
    self.balanceOf[_to] += _value
    log Transfer(empty(address), _to, _value)
//mintable]
//[burnable

@external
def burn(_value: uint256):
//[pausable
    assert not self.paused, "Token is paused"
//pausable]
    self.balanceOf[msg.sender] -= _value
    self.totalSupply -= _value
    log Transfer(msg.sender, empty(address), _value)
//burnable]
