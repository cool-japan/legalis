// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.20;

/// Cases for the reports on sources. What each report has to find here is in
/// src/generate/source_reports/tests.rs.
library Fees {
    function share(uint256 amount, uint256 rate) internal pure returns (uint256) {
        return (amount * rate) / 10000;
    }

    function unusedShare(uint256 amount) internal pure returns (uint256) {
        return amount / 2;
    }
}

contract Register {
    enum State { Open, Closed }

    struct Entry {
        uint128 amount;
        address owner;
        uint128 deposit;
        bool closed;
    }

    error Refused(string reason);
    error NeverRaised();
    event Added(address indexed owner, string note);
    event NeverEmitted();

    uint128 internal low;
    uint256 internal wide;
    uint128 internal high;
    bool internal open;
    address internal keeper;
    State internal state;

    uint256 public limit = 100 * 2;
    uint256 internal factor = LIMIT_FACTOR + 1;
    uint256 internal constant LIMIT_FACTOR = 3;
    bytes32 internal topic = keccak256("register");
    string public title = "Register";
    string public motto = "changes";
    uint256 internal created = block.timestamp;
    address public chair;
    address public clerk;
    address public never;
    uint256 internal log;
    uint256 private forgotten;
    uint256[4] internal parts;
    mapping(address => Entry) internal entries;

    /// @dev used by nobody
    modifier spare() {
        _;
    }

    modifier onlyChair() {
        require(msg.sender == chair, "not the chair");
        _;
    }

    constructor(address first, address second) {
        chair = first;
        if (second != address(0)) {
            clerk = second;
        }
        keeper = first;
    }

    // --- calldata ---

    function digest(string memory text) external pure returns (bytes32) {
        return keccak256(bytes(text));
    }

    function total(uint256[] memory values, uint256 from) external pure returns (uint256 sum) {
        for (uint256 i = from; i < values.length; i++) {
            sum += values[i];
        }
    }

    function add(Entry memory entry, string memory note) external onlyChair {
        require(!entry.closed, "closed");
        entries[entry.owner].amount = entry.amount + low;
        emit Added(entry.owner, note);
    }

    function echo(bytes memory data) external pure returns (bytes memory) {
        return data;
    }

    function changed(uint256[] memory values) external pure returns (uint256) {
        values[0] = 1;
        return values[0];
    }

    function aliased(uint256[] memory values) external pure returns (uint256) {
        uint256[] memory other = values;
        other[0] = 1;
        return values[0];
    }

    function passed(uint256[] memory values) external pure returns (uint256) {
        _bump(values);
        return values[0];
    }

    function measured(bytes memory data) external pure returns (uint256 size) {
        assembly {
            size := mload(data)
        }
    }

    function nested(uint256[][] memory values) external pure returns (uint256) {
        uint256[] memory row = values[0];
        row[0] = 7;
        return values[0][0];
    }

    function twice(uint256[] memory values) public pure returns (uint256) {
        return values.length;
    }

    function callTwice() external pure returns (uint256) {
        return twice(new uint256[](2));
    }

    function _bump(uint256[] memory values) private pure {
        values[0]++;
    }

    // --- writes ---

    function turn() external {
        low += 1;
        wide = low;
        high = uint128(wide);
        open = !open;
        keeper = open ? keeper : msg.sender;
        state = State.Closed;
        motto = "changed";
        log = block.number;
        log++;
    }

    function facts() external view returns (uint256, bytes32, State, address, uint256) {
        return (Fees.share(factor + created, 5) + high, topic, state, keeper, parts[0]);
    }

    function refuse() external pure {
        revert Refused("always");
    }

    // --- loops ---

    function fill() external {
        for (uint256 i = 0; i < 3; ++i) {
            uint256 half = i / 2;
            parts[i] = half + i;
        }
        for (uint256 i = 0; i < parts.length; i++) parts[i] += uint256(keccak256(abi.encodePacked(i)));
        for (uint8 i = 6; i > 0; i -= 2) {
            parts[0] += i;
            for (uint256 j = 0; j < i; j++) {
                if (j == 1) break;
                parts[1] += j * i;
            }
        }
    }

    function others(uint256 n) external {
        for (uint256 i = 0; i < n; i++) parts[0] += i;
        for (uint256 i = 0; i < 100; i++) parts[0] += i;
        for (uint256 i = 0; i < 4; i++) {
            if (parts[i] > 0) continue;
            parts[i] = 1;
        }
        for (uint256 i = 0; i < 4; i++) {
            i++;
            parts[0]++;
        }
    }

    // --- dead code ---

    function _dead(uint256 a) internal pure returns (uint256) {
        return _deadToo(a);
    }

    /// @dev reached from _dead only
    function _deadToo(uint256 a) private pure returns (uint256) {
        return a + 1;
    }
}
