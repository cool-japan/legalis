//[modules
/// @dev What a module of the account has to offer
interface IModule {
    /// @dev Called once when the module is installed
    function initialize(address account) external;

    /// @dev Called when the owner has the account run the module, which may
    /// call `executeFromModule` in turn
    function execute(bytes calldata data) external returns (bytes memory);
}

//modules]
/// @title __NAME__
/// @notice A smart account that acts for its owner__MODULAR__
contract __NAME__ {
    address public owner;
//[modules

    struct Module {
        address moduleAddress;
        bool enabled;
        string name;
    }

    mapping(address => Module) public modules;
//[registry
    address[] private installedModules;
//registry]
//[permissions
    /// @notice The functions that a module may have the account call
    mapping(address => mapping(address => mapping(bytes4 => bool))) public permitted;

    event PermissionSet(address indexed module, address indexed target, bytes4 indexed selector, bool allowed);
//permissions]

    event ModuleInstalled(address indexed module, string name);
    event ModuleUninstalled(address indexed module);
    event ModuleExecuted(address indexed module);
//modules]

    event Executed(address indexed caller, address indexed target, uint256 value, bytes4 selector);
    event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);

    modifier onlyOwner() {
        require(msg.sender == owner, "Not owner");
        _;
    }

    constructor(__CONSTRUCTOR__) payable {
        owner = msg.sender;
        emit OwnershipTransferred(address(0), msg.sender);
__INSTALL__    }

    receive() external payable {}

    /// @notice Have the account call `target`
    function execute(address target, uint256 value, bytes calldata data)
        external
        onlyOwner
        returns (bytes memory)
    {
        return _call(target, value, data);
    }

    function transferOwnership(address newOwner) external onlyOwner {
        require(newOwner != address(0) && newOwner != address(this), "Invalid owner");
        emit OwnershipTransferred(owner, newOwner);
        owner = newOwner;
    }

//[modules
    /// @notice Install a new module
    /// @dev Install only what you trust: a module has the account make calls
//[!permissions
    /// with everything that the account owns
//!permissions]
    function installModule(address module, string calldata name) external onlyOwner {
        _install(module, name);
    }

    /// @notice Uninstall a module
//[permissions
    /// @dev Its permissions stay noted, and are in force again if it is installed again
//permissions]
    function uninstallModule(address module) external onlyOwner {
        require(modules[module].enabled, "Module not installed");
        delete modules[module];
//[registry
        for (uint256 i = 0; i < installedModules.length; i++) {
            if (installedModules[i] == module) {
                installedModules[i] = installedModules[installedModules.length - 1];
                installedModules.pop();
                break;
            }
        }
//registry]
        emit ModuleUninstalled(module);
    }

    /// @notice Run a module
    function executeModule(address module, bytes calldata data) external onlyOwner returns (bytes memory result) {
        require(modules[module].enabled, "Module not installed");
        result = IModule(module).execute(data);
        emit ModuleExecuted(module);
    }

    /// @notice Called by an installed module: have the account call `target`
    function executeFromModule(address target, uint256 value, bytes calldata data) external returns (bytes memory) {
        require(modules[msg.sender].enabled, "Module not installed");
        require(target != address(this), "Not the account itself");
//[permissions
        require(permitted[msg.sender][target][_selector(data)], "Not permitted");
//permissions]
        return _call(target, value, data);
    }

//[permissions
    /// @notice Let a module have the account call a function, or stop it
    /// @param selector The function; 0x00000000 for a transfer of the coin alone
    function setPermission(address module, address target, bytes4 selector, bool allowed) external onlyOwner {
        permitted[module][target][selector] = allowed;
        emit PermissionSet(module, target, selector, allowed);
    }

//permissions]
//[registry
    /// @notice Get all installed modules
    function getInstalledModules() external view returns (address[] memory) {
        return installedModules;
    }

//registry]
    function _install(address module, string memory name) private {
        require(module.code.length > 0, "Module has no code");
        require(!modules[module].enabled, "Module already installed");
        modules[module] = Module(module, true, name);
//[registry
        installedModules.push(module);
//registry]
        IModule(module).initialize(address(this));
        emit ModuleInstalled(module, name);
    }

//modules]
    function _selector(bytes calldata data) private pure returns (bytes4) {
        require(data.length == 0 || data.length >= 4, "Incomplete selector");
        return data.length == 0 ? bytes4(0) : bytes4(data[:4]);
    }

    function _call(address target, uint256 value, bytes calldata data) private returns (bytes memory result) {
        require(data.length == 0 || target.code.length > 0, "Target has no code");
        bytes4 selector = _selector(data);
        bool success;
        (success, result) = target.call{value: value}(data);
        if (!success) {
            require(result.length > 0, "Call failed");
            assembly { revert(add(result, 32), mload(result)) }
        }
        emit Executed(msg.sender, target, value, selector);
    }
}
