import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";

/// @title EnterpriseRBAC
/// @notice Roles of an enterprise, with an end, an order and a record of the reasons
/// @dev A role that has ended is no role any more, for `hasRole` and `onlyRole` too.
contract EnterpriseRBAC is AccessControl {
    struct RoleAssignment {
        bool active;
        uint256 assignedAt;
        /// 0 for a role without an end
        uint256 expiresAt;
        address assignedBy;
    }

    mapping(bytes32 => mapping(address => RoleAssignment)) private _assignments;
//[hierarchy
    /// @notice The role above another one, 0 for none. The default admin role is above none
    mapping(bytes32 => bytes32) public parentRole;
    uint256 public constant MAX_DEPTH = 16;
//hierarchy]

__ROLES__    bool public constant hierarchicalEnabled = __HIERARCHY__;
    /// @notice Roles can be granted after the deployment
    bool public constant dynamicAssignmentEnabled = __DYNAMIC__;
    bool public constant roleExpirationEnabled = __EXPIRATION__;
    bool public constant auditLoggingEnabled = __AUDIT__;

//[audit
    event RoleGrantedWithExpiry(
        bytes32 indexed role,
        address indexed account,
        uint256 expiresAt,
        address indexed grantedBy
    );
    event RoleRevokedWithReason(
        bytes32 indexed role,
        address indexed account,
        string reason,
        address indexed revokedBy
    );
//audit]
//[expiration
    event RoleExpired(bytes32 indexed role, address indexed account);
//expiration]
//[hierarchy
    event RoleHierarchyUpdated(bytes32 indexed parentRole, bytes32 indexed childRole);
//hierarchy]

__CONSTRUCTOR__        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
__HOLDERS__    }

    /// @notice Whether an account has a role that has not ended
    function hasRole(bytes32 role, address account) public view override returns (bool) {
        uint256 expiresAt = _assignments[role][account].expiresAt;
        return super.hasRole(role, account) && (expiresAt == 0 || expiresAt > block.timestamp);
    }

    /// @notice The same as `hasRole`
    function hasValidRole(bytes32 role, address account) external view returns (bool) {
        return hasRole(role, account);
    }
//[!dynamic

    /// @notice Refused: the roles were given at the deployment
    function grantRole(bytes32, address) public pure override {
        revert("Dynamic assignment not enabled");
    }
//!dynamic]
//[dynamic
//[expiration

    /// @notice Grant a role that ends at `expiresAt`
    function grantRoleWithExpiry(bytes32 role, address account, uint256 expiresAt)
        external
        onlyRole(getRoleAdmin(role))
    {
        require(expiresAt > block.timestamp, "Invalid expiration");
        require(role != DEFAULT_ADMIN_ROLE, "The admin role has no end");
        _grantRole(role, account);
        _assignments[role][account].expiresAt = expiresAt;
//[audit
        emit RoleGrantedWithExpiry(role, account, expiresAt, msg.sender);
//audit]
    }
//expiration]
//dynamic]

    /// @notice Revoke role with reason
    function revokeRoleWithReason(bytes32 role, address account, string calldata reason)
        external
        onlyRole(getRoleAdmin(role))
    {
        require(_revokeRole(role, account), "Account has not the role");
//[audit
        emit RoleRevokedWithReason(role, account, reason, msg.sender);
//audit]
//[!audit
        reason;
//!audit]
    }
//[hierarchy

    /// @notice Whether an account has a role, or one above it
    function hasRoleOrParent(bytes32 role, address account) public view returns (bool) {
        for (uint256 i = 0; i <= MAX_DEPTH; i++) {
            if (hasRole(role, account)) return true;
            if (role == DEFAULT_ADMIN_ROLE) return false;
            // Without a role above it, the next one is the default admin role
            role = parentRole[role];
        }
        return false;
    }

    /// @notice Puts a role above another one
    function setRoleHierarchy(bytes32 parent, bytes32 child) external onlyRole(DEFAULT_ADMIN_ROLE) {
        require(child != DEFAULT_ADMIN_ROLE, "The admin role is above all");
        bytes32 above = parent;
        for (uint256 i = 0; above != DEFAULT_ADMIN_ROLE; i++) {
            require(above != child, "Roles above each other");
            require(i < MAX_DEPTH, "Hierarchy too deep");
            above = parentRole[above];
        }
        parentRole[child] = parent;
        emit RoleHierarchyUpdated(parent, child);
    }
//hierarchy]
//[expiration

    /// @notice Clears roles that have ended. They have no effect before that either
    function expireRoles(bytes32 role, address[] calldata accounts) external {
        for (uint256 i = 0; i < accounts.length; i++) {
            RoleAssignment storage assignment = _assignments[role][accounts[i]];
            if (assignment.expiresAt != 0 && assignment.expiresAt <= block.timestamp) {
                _revokeRole(role, accounts[i]);
                emit RoleExpired(role, accounts[i]);
            }
        }
    }
//expiration]

    /// @notice Get role assignment details; `active` is false for a role that has ended
    function getRoleAssignment(bytes32 role, address account) external view returns (
        bool active,
        uint256 assignedAt,
        uint256 expiresAt,
        address assignedBy
    ) {
        RoleAssignment storage assignment = _assignments[role][account];
        return (
            hasRole(role, account),
            assignment.assignedAt,
            assignment.expiresAt,
            assignment.assignedBy
        );
    }

    /// @dev A grant has no end, unless `grantRoleWithExpiry` sets one afterwards
    function _grantRole(bytes32 role, address account) internal override returns (bool granted) {
        // The base contract still has a role that has ended
        if (!hasRole(role, account)) _revokeRole(role, account);
        granted = super._grantRole(role, account);
        _assignments[role][account] = RoleAssignment(true, block.timestamp, 0, msg.sender);
    }

    function _revokeRole(bytes32 role, address account) internal override returns (bool revoked) {
        // The base contract clears only what `hasRole` sees
        delete _assignments[role][account];
        return super._revokeRole(role, account);
    }
}
