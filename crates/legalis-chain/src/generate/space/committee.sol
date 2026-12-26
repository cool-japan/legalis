/// @dev Accounts whose confirmations count, each once. They are fixed when the contract is made
abstract contract Committee {
    address[] public members;
    /// @dev Position in `members` plus 1
    mapping(address => uint256) private seats;

    constructor(address[] memory initialMembers) {
        require(initialMembers.length > 0 && initialMembers.length <= 256, "Invalid number of members");
        for (uint256 i = 0; i < initialMembers.length; i++) {
            address member = initialMembers[i];
            require(member != address(0) && seats[member] == 0, "Invalid member");
            seats[member] = i + 1;
        }
        members = initialMembers;
    }

    modifier onlyMember() {
        require(seats[msg.sender] != 0, "Not a member");
        _;
    }

    function isMember(address account) public view returns (bool) {
        return seats[account] != 0;
    }

    function memberCount() public view returns (uint256) {
        return members.length;
    }

    /// @dev `confirmed` with the bit of a member, which must not be set yet
    function _confirmedBy(uint256 confirmed, address member) internal view returns (uint256) {
        uint256 bit = uint256(1) << (seats[member] - 1);
        require(confirmed & bit == 0, "Already confirmed");
        return confirmed | bit;
    }
}

