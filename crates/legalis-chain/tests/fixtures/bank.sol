// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.20;
interface IERC20 { function transferFrom(address a, address b, uint256 c) external returns (bool); }
library Sums { function plus(uint256 a, uint256 b) internal pure returns (uint256) { return a + b; } }
abstract contract Owned {
    address internal owner;
    modifier onlyOwner() { require(msg.sender == owner, "no"); _; }
    constructor(address first) { owner = first; }
    function hook(uint256 amount) internal virtual { spent += amount; }
    uint256 internal spent;
}
contract Bank is Owned {
    using Sums for uint256;
    struct Account { uint256 balance; uint256[] log; }
    mapping(address => Account) private accounts;
    IERC20 public immutable token;
    uint256 public total;
    event Paid(address who, uint256 amount);
    constructor(IERC20 t) Owned(msg.sender) { token = t; }
    receive() external payable {}
    function pay(uint256 amount) external returns (uint256) {
        Account storage a = accounts[msg.sender];
        a.balance = a.balance.plus(amount);
        accounts[msg.sender].log.push(amount);
        token.transferFrom(msg.sender, address(this), amount);
        hook(amount);
        emit Paid(msg.sender, amount);
        return a.balance;
    }
    function hook(uint256 amount) internal override { super.hook(amount); total++; }
    function shadow(uint256 total) external pure returns (uint256) { return total; }
    function scoped() external view returns (uint256) { { uint256 total = 1; total; } return total; }
    function sweep(address payable to) external onlyOwner {
        (bool ok, ) = to.call{value: address(this).balance}("");
        require(ok);
        delete accounts[to];
    }
    function _never() private {}
}
