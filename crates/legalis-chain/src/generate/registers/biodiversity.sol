//[verified
__ATTESTED__
//verified]
/// @title __NAME__
/// @notice Impacts on nature and the areas that make up for them, at __RATIO0__:__RATIO1__
//[verified
/// @dev Whoever registers an impact claims offsets; one counts once a registered signer has
/// confirmed it with an EIP-712 statement
//verified]
//[!verified
/// @dev The admin enters the offsets, and the contract trusts him with them
//!verified]
contract __NAME__ __BASE__{
    struct Impact {
        address developer;
        /// @dev In square metres
        uint256 area;
        uint256 offsetRequired;
        uint256 offsetAchieved;
//[species
        uint256 speciesCount;
//species]
//[habitat
        /// @dev Hash of the description of the habitat
        bytes32 habitat;
//habitat]
    }

    struct Offset {
        uint256 impactId;
        uint256 area;
        bool counted;
//[species
        uint256 speciesCount;
//species]
//[habitat
        bytes32 habitat;
//habitat]
    }

    address public immutable admin;
    mapping(uint256 => Impact) public impacts;
    uint256 public impactCount;
    mapping(uint256 => Offset) public offsets;
    uint256 public offsetCount;
//[species
    /// @notice Most species on an area that counts for an impact
    mapping(uint256 impactId => uint256) public speciesFound;
//species]

    event ImpactRegistered(uint256 indexed impactId, address indexed developer, uint256 area, uint256 offsetRequired);
    event OffsetRecorded(uint256 indexed offsetId, uint256 indexed impactId, uint256 area);
    event OffsetAchieved(uint256 indexed offsetId, uint256 indexed impactId, uint256 area);

__DECLARATION__
    constructor(__PARAMETER__) __INITIALIZER__{
        admin = msg.sender;
    }

    /// @notice Register an impact of the caller on nature
    function registerImpact(uint256 area__FIELDS__) external returns (uint256 impactId) {
        require(area > 0 && area <= type(uint128).max, "Invalid area");
//[habitat
        require(habitat != bytes32(0), "Habitat required");
//habitat]
        impactId = impactCount++;
        // Rounded up
        uint256 offsetRequired = (area * __RATIO0__ + __RATIO1__ - 1) / __RATIO1__;
        impacts[impactId] = Impact(msg.sender, area, offsetRequired, 0__VALUES__);
        emit ImpactRegistered(impactId, msg.sender, area, offsetRequired);
    }

    /// @notice Record an area that makes up for an impact
    function recordOffset(uint256 impactId, uint256 area__FIELDS__) external returns (uint256 offsetId) {
        require(impactId < impactCount, "No such impact");
//[verified
        require(msg.sender == impacts[impactId].developer || msg.sender == admin, "Not authorized");
//verified]
//[!verified
        require(msg.sender == admin, "Not authorized");
//!verified]
        require(area > 0 && area <= type(uint128).max, "Invalid area");
//[habitat
        require(habitat == impacts[impactId].habitat, "Another habitat");
//habitat]
        offsetId = offsetCount++;
        offsets[offsetId] = Offset(impactId, area, false__VALUES__);
        emit OffsetRecorded(offsetId, impactId, area);
//[!verified
        _count(offsetId);
//!verified]
    }

//[verified
    /// @notice Count an offset, with the statement of a registered signer
    function verifyOffset(uint256 offsetId, uint256 deadline, bytes calldata signature) external {
        require(offsetId < offsetCount, "No such offset");
        require(!offsets[offsetId].counted, "Already verified");
__REQUIRE__
        _count(offsetId);
    }

//verified]
    /// @notice Whether the areas that count make up for an impact
//[species
    /// and at least as many species were found on one of them
//species]
    function isOffsetComplete(uint256 impactId) external view returns (bool) {
        require(impactId < impactCount, "No such impact");
//[species
        if (speciesFound[impactId] < impacts[impactId].speciesCount) return false;
//species]
        return impacts[impactId].offsetAchieved >= impacts[impactId].offsetRequired;
    }

    function _count(uint256 offsetId) private {
        Offset storage offset = offsets[offsetId];
        offset.counted = true;
        impacts[offset.impactId].offsetAchieved += offset.area;
//[species
        if (offset.speciesCount > speciesFound[offset.impactId]) {
            speciesFound[offset.impactId] = offset.speciesCount;
        }
//species]
        emit OffsetAchieved(offsetId, offset.impactId, offset.area);
    }
}
