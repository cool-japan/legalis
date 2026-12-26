import {BeaconProxy} from "@openzeppelin/contracts/proxy/beacon/BeaconProxy.sol";
import {UpgradeableBeacon} from "@openzeppelin/contracts/proxy/beacon/UpgradeableBeacon.sol";

/// @title __NAME__Beacon
/// @notice Beacon for upgradeable proxies
/// @dev For version 5 of the OpenZeppelin contracts. Who creates it owns it, and can upgrade
/// every proxy at once
contract __NAME__Beacon is UpgradeableBeacon {
    /// @notice Create beacon with initial implementation
    /// @param implementation Address of initial implementation
    constructor(address implementation) UpgradeableBeacon(implementation, msg.sender) {}
}

/// @title __NAME__ProxyFactory
/// @notice Factory for creating beacon proxies
/// @dev Anybody can create one
contract __NAME__ProxyFactory {
    address public immutable beacon;
    address[] public allProxies;

    event ProxyCreated(address indexed proxy, uint256 index);

    /// @notice Create factory with beacon
    /// @param _beacon Address of beacon contract
    constructor(address _beacon) {
        require(_beacon.code.length > 0, "Invalid beacon");
        beacon = _beacon;
    }

    /// @notice Create new proxy instance
    /// @param data Initialization data
    function createProxy(bytes memory data) external returns (address) {
        BeaconProxy proxy = new BeaconProxy(beacon, data);
        address proxyAddress = address(proxy);
        allProxies.push(proxyAddress);
        emit ProxyCreated(proxyAddress, allProxies.length - 1);
        return proxyAddress;
    }

    /// @notice Get total number of proxies
    function getProxyCount() external view returns (uint256) {
        return allProxies.length;
    }
}
