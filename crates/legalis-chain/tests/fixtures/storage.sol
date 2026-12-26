// SPDX-License-Identifier: Apache-2.0
// Cases for the storage layout and the selectors; solc's own answers are in
// storage_solc.json.
pragma solidity ^0.8.29;

type Price is uint96;
type Key is bytes4;
uint256 constant FREE = 3;
enum Level { Low, Middle, High }
struct Pair { uint128 left; uint64 right; }

interface IToken {
    struct Quote { address from; Price price; }
    function transfer(address to, uint256 amount) external returns (bool);
    function quote(Quote calldata q, Quote[] calldata more) external view returns (Quote memory);
}

library Sums {
    struct Sum { uint248 total; bool known; }
}

abstract contract Base {
    address internal admin;
    uint8 internal version;
    uint256[FREE * 2 + 1] private __gap;
}

contract Left is Base {
    bool internal left;
}

contract Right is Base {
    uint16 internal right;
    mapping(address => mapping(uint256 => Pair)) public pairs;
}

contract Packed is Left, Right {
    uint8 constant SIZE = 5;
    uint256 public immutable start = block.number;
    uint128 public a;
    uint256 public b;
    uint128 public c;
    uint64 public d;
    int72 public e;
    Price public price;
    Key public key;
    Level public level;
    IToken public token;
    bytes public data;
    string public text;
    bool transient lock;
    bytes3[SIZE] public tags;
    uint128[3] public thirds;
    uint136[2] public wide;
    Pair public pair;
    Pair[2] public two;
    Pair[] public many;
    Sums.Sum internal sum;
    IToken.Quote internal last;
    bool public flag;
    function() internal inside;
    function(uint256) external returns (bool) public outside;
    uint8 public tail;
    uint8[2][3] public grid;
    address payable public payee;

    struct Node { uint256 value; mapping(uint256 => Node) next; Node[] list; }
    Node internal root;

    function set(Price p, Key k, Level l, IToken t, Pair memory q, uint8[SIZE][] memory s) external {}
    function set(uint256 x) external {}
    function call(function(uint256) external returns (bool) f, address payable to) external {}
}

contract Shifted layout at 0x100 + 5 {
    uint8 internal first;
    uint256 internal second;
}
