import {UUPSUpgradeable} from "@openzeppelin/contracts/proxy/utils/UUPSUpgradeable.sol";
import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";

/// @title __NAME__
/// @notice UUPS Upgradeable Proxy Pattern
/// @dev The implementation behind an ERC1967Proxy, for version 5 of the OpenZeppelin contracts.
/// Give the proxy the call of `initialize` when it is created: until then anybody can make it
contract __NAME__ is UUPSUpgradeable, OwnableUpgradeable {
    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor() {
        _disableInitializers();
    }

    /// @notice Initialize the contract; who creates the proxy becomes the owner
    function initialize() public initializer {
        __Ownable_init(msg.sender);
    }

    /// @notice Authorize upgrade (only owner)
    /// @param newImplementation Address of new implementation
    function _authorizeUpgrade(address newImplementation) internal override onlyOwner {}

    /// @notice Get implementation version
    function version() public pure virtual returns (string memory) {
        return "1.0.0";
    }
}
