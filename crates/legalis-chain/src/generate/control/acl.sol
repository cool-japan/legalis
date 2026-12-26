/// @title __NAME__
/// @notice Decides who may do what
/// @dev The deployer is the first admin. Nobody else grants, revokes or changes a policy
contract __NAME__ {
    /// @notice The role of those who administer this contract
    bytes32 public constant DEFAULT_ADMIN_ROLE = 0x00;
__CONSTANTS__
    mapping(address => bool) private admins;
    uint256 public adminCount;

    event RoleGranted(bytes32 indexed role, address indexed account);
    event RoleRevoked(bytes32 indexed role, address indexed account);
//[rbac

//[time_based
    struct Period {
        uint64 from;
        uint64 until;
    }

    /// @dev `until` is 0 for an account without the role
    mapping(bytes32 => mapping(address => Period)) private members;

    event RolePeriod(bytes32 indexed role, address indexed account, uint64 from, uint64 until);
//time_based]
//[!time_based
    mapping(bytes32 => mapping(address => bool)) private members;
//!time_based]
    mapping(bytes32 => bool) public roleExists;
    bytes32[] public roleList;
//[role_hierarchy

    /// @notice Longest chain of roles that include each other
    uint256 public constant MAX_DEPTH = 16;
    /// @notice Who has the parent of a role has the role too
    mapping(bytes32 => bytes32) public parentOf;

    event RoleParentSet(bytes32 indexed role, bytes32 indexed parent);
//role_hierarchy]
//rbac]
//[abac

    enum Comparison { Equal, NotEqual, AtLeast, AtMost }

    /// @dev What an attribute has to be, as a number or 32 bytes
    struct Requirement {
        bytes32 attribute;
        Comparison comparison;
        bytes32 value;
    }

    /// @notice Most requirements of a policy
    uint256 public constant MAX_REQUIREMENTS = 16;

    mapping(address => mapping(bytes32 => bytes32)) private attributes;
    mapping(address => mapping(bytes32 => bool)) private stated;
    mapping(bytes32 => Requirement[]) private policies;

    event AttributeSet(address indexed account, bytes32 indexed attribute, bytes32 value);
    event AttributeCleared(address indexed account, bytes32 indexed attribute);
    event PolicySet(bytes32 indexed action, uint256 requirements);
//abac]

    modifier onlyAdmin() {
        require(admins[msg.sender], "Only an admin");
        _;
    }

    constructor() {
        admins[msg.sender] = true;
        adminCount = 1;
        emit RoleGranted(DEFAULT_ADMIN_ROLE, msg.sender);
__ROLES__    }

//[rbac
    /// @notice Grant a role; DEFAULT_ADMIN_ROLE makes another admin
//[time_based
    /// @dev Without an end: grantRoleFor grants for a period
//time_based]
    function grantRole(bytes32 role, address account) external onlyAdmin {
        require(account != address(0), "Invalid account");
        if (role == DEFAULT_ADMIN_ROLE) {
            _addAdmin(account);
            return;
        }
        require(roleExists[role], "Unknown role");
//[time_based
        members[role][account] = Period(uint64(block.timestamp), type(uint64).max);
        emit RolePeriod(role, account, uint64(block.timestamp), type(uint64).max);
//time_based]
//[!time_based
        members[role][account] = true;
//!time_based]
        emit RoleGranted(role, account);
    }

//[time_based
    /// @notice Grant a role from one time to another, both included
    function grantRoleFor(bytes32 role, address account, uint64 from, uint64 until) external onlyAdmin {
        require(account != address(0), "Invalid account");
        require(role != DEFAULT_ADMIN_ROLE, "Admins have no period");
        require(roleExists[role], "Unknown role");
        require(from <= until && until >= block.timestamp, "Invalid period");
        members[role][account] = Period(from, until);
        emit RolePeriod(role, account, from, until);
        emit RoleGranted(role, account);
    }

    /// @notice When an account has a role by its own grant; 0 and 0 for never
    function rolePeriod(bytes32 role, address account) external view returns (uint64 from, uint64 until) {
        Period memory period = members[role][account];
        return (period.from, period.until);
    }

//time_based]
    /// @notice Take a role away from an account
    function revokeRole(bytes32 role, address account) external onlyAdmin {
        _revoke(role, account);
    }

    /// @notice Give up a role of your own
    function renounceRole(bytes32 role) external {
        if (role == DEFAULT_ADMIN_ROLE) {
            require(admins[msg.sender], "Only an admin");
        }
        _revoke(role, msg.sender);
    }

    /// @notice Add a role that can be granted
    function addRole(bytes32 role) external onlyAdmin {
        _addRole(role);
    }

    /// @notice Whether an account has a role now
//[role_hierarchy
    /// @dev By its own grant, or by that of a role above it
//role_hierarchy]
    function hasRole(bytes32 role, address account) public view returns (bool) {
        if (role == DEFAULT_ADMIN_ROLE) {
            return admins[account];
        }
//[role_hierarchy
        for (uint256 i = 0; i <= MAX_DEPTH && role != 0; i++) {
            if (_granted(role, account)) {
                return true;
            }
            role = parentOf[role];
        }
        return false;
//role_hierarchy]
//[!role_hierarchy
        return _granted(role, account);
//!role_hierarchy]
    }

//[role_hierarchy
    /// @notice Put a role below another, or below none with 0
    function setRoleParent(bytes32 role, bytes32 parent) external onlyAdmin {
        _setParent(role, parent);
    }

    function _setParent(bytes32 role, bytes32 parent) private {
        require(roleExists[role], "Unknown role");
        require(parent == 0 || roleExists[parent], "Unknown parent");
        parentOf[role] = parent;
        // Neither this role nor one below it may end above itself, or too deep.
        for (uint256 i = 0; i < roleList.length; i++) {
            bytes32 above = roleList[i];
            uint256 depth = 0;
            while (above != 0) {
                require(depth <= MAX_DEPTH, "Circular or too deep");
                above = parentOf[above];
                depth++;
            }
        }
        emit RoleParentSet(role, parent);
    }

//role_hierarchy]
    function _granted(bytes32 role, address account) private view returns (bool) {
//[time_based
        Period memory period = members[role][account];
        return period.until != 0 && period.from <= block.timestamp && block.timestamp <= period.until;
//time_based]
//[!time_based
        return members[role][account];
//!time_based]
    }

    function _addRole(bytes32 role) private {
        require(role != DEFAULT_ADMIN_ROLE && !roleExists[role], "Role already there");
        require(roleList.length < 256, "Too many roles");
        roleExists[role] = true;
        roleList.push(role);
    }

    function _revoke(bytes32 role, address account) private {
        if (role == DEFAULT_ADMIN_ROLE) {
            _removeAdmin(account);
            return;
        }
        delete members[role][account];
        emit RoleRevoked(role, account);
    }

//rbac]
//[!rbac
    /// @notice Make another admin
    function addAdmin(address account) external onlyAdmin {
        require(account != address(0), "Invalid account");
        _addAdmin(account);
    }

    /// @notice Remove an admin, but not the last one
    function removeAdmin(address account) external onlyAdmin {
        _removeAdmin(account);
    }

//!rbac]
//[abac
    /// @notice State a fact about an account
    function setAttribute(address account, bytes32 attribute, bytes32 value) external onlyAdmin {
        attributes[account][attribute] = value;
        stated[account][attribute] = true;
        emit AttributeSet(account, attribute, value);
    }

    /// @notice Withdraw a fact: no requirement about it is met any more
    function clearAttribute(address account, bytes32 attribute) external onlyAdmin {
        delete attributes[account][attribute];
        delete stated[account][attribute];
        emit AttributeCleared(account, attribute);
    }

    /// @notice What is stated about an account
    function attributeOf(address account, bytes32 attribute) external view returns (bool known, bytes32 value) {
        return (stated[account][attribute], attributes[account][attribute]);
    }

    /// @notice Set what an action requires; without requirements nobody may do it
    function setPolicy(bytes32 action, Requirement[] calldata requirements) external onlyAdmin {
        require(requirements.length <= MAX_REQUIREMENTS, "Too many requirements");
        delete policies[action];
        for (uint256 i = 0; i < requirements.length; i++) {
            policies[action].push(requirements[i]);
        }
        emit PolicySet(action, requirements.length);
    }

    /// @notice The requirements of an action
    function policyOf(bytes32 action) external view returns (Requirement[] memory) {
        return policies[action];
    }

    /// @notice Whether the attributes of an account meet every requirement of an action
    /// @dev False for an action without a policy, and for an attribute that nobody stated
    function isAllowed(address account, bytes32 action) external view returns (bool) {
        Requirement[] storage requirements = policies[action];
        uint256 count = requirements.length;
        for (uint256 i = 0; i < count; i++) {
            Requirement memory r = requirements[i];
            if (!stated[account][r.attribute]) {
                return false;
            }
            bytes32 value = attributes[account][r.attribute];
            bool met;
            if (r.comparison == Comparison.Equal) {
                met = value == r.value;
            } else if (r.comparison == Comparison.NotEqual) {
                met = value != r.value;
            } else if (r.comparison == Comparison.AtLeast) {
                met = uint256(value) >= uint256(r.value);
            } else {
                met = uint256(value) <= uint256(r.value);
            }
            if (!met) {
                return false;
            }
        }
        return count > 0;
    }

//abac]
    function _addAdmin(address account) private {
        require(!admins[account], "Already an admin");
        admins[account] = true;
        adminCount++;
        emit RoleGranted(DEFAULT_ADMIN_ROLE, account);
    }

    function _removeAdmin(address account) private {
        require(admins[account], "Not an admin");
        require(adminCount > 1, "The last admin stays");
        admins[account] = false;
        adminCount--;
        emit RoleRevoked(DEFAULT_ADMIN_ROLE, account);
    }
}
