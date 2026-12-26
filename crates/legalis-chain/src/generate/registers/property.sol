import "@openzeppelin/contracts/access/Ownable2Step.sol";
import "@openzeppelin/contracts/token/ERC721/ERC721.sol";
//[rental
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";
//rental]

//[rental
/// @dev ERC-4907: a user of a token besides its owner
interface IERC4907 {
    event UpdateUser(uint256 indexed tokenId, address indexed user, uint64 expires);

    function setUser(uint256 tokenId, address user, uint64 expires) external;

    function userOf(uint256 tokenId) external view returns (address);

    function userExpires(uint256 tokenId) external view returns (uint256);
}

//rental]
/// @title __NAME__
/// @notice Virtual property (__KIND__) as tokens of ERC-721, which its registrar creates
//[rental
/// @dev Owners rent it out by ERC-4907. A platform has to ask `userOf` who may use it.
//rental]
contract __NAME__ is ERC721, Ownable2Step__RENTAL_BASE__ {
    mapping(uint256 propertyId => string) private metadataOf;
    uint256 public propertyCount;
//[subdivision
    /// @notice Most parts of one subdivision
    uint256 public constant MAX_PARTS = 50;
    /// @notice The property that this one was a part of, plus 1; 0 for none
    mapping(uint256 propertyId => uint256) public parentPlusOne;
//subdivision]
//[platforms
    /// @notice Under which name another platform shows the property, as its owner states it
    mapping(uint256 propertyId => mapping(string platform => string)) public platformReference;
//platforms]
//[rental

    struct Offer {
        /// @dev In wei; 0 when it is not for rent
        uint256 pricePerDay;
        uint256 maxDays;
    }

    struct Rental {
        address tenant;
        uint64 endTime;
    }

    mapping(uint256 propertyId => Offer) public offers;
    mapping(uint256 propertyId => Rental) private rentals;
    /// @notice Rents that `withdraw` pays out
    mapping(address => uint256) public credits;

    event RentalOffered(uint256 indexed propertyId, uint256 pricePerDay, uint256 maxDays);
    event PropertyRented(uint256 indexed propertyId, address indexed tenant, uint256 endTime, uint256 price);
    event Withdrawn(address indexed account, uint256 amount);
//rental]

    event PropertyCreated(uint256 indexed propertyId, address indexed owner);
//[subdivision
    event PropertySubdivided(uint256 indexed propertyId, uint256 firstPart, uint256 parts);
//subdivision]
//[platforms
    event PlatformReferenceSet(uint256 indexed propertyId, string platform, string name);
//platforms]

    constructor() ERC721("__NAME__", "VPROP") Ownable(msg.sender) {}

    /// @notice Create a property (registrar only)
    /// @param metadata The address of its description
    function createProperty(address to, string calldata metadata) external onlyOwner returns (uint256 propertyId) {
        return _create(to, metadata);
    }

    /// @notice The address of the description of a property
    function tokenURI(uint256 propertyId) public view override returns (string memory) {
        _requireOwned(propertyId);
        return metadataOf[propertyId];
    }
//[subdivision

    /// @notice Replace a property of the caller by parts of it
    /// @return firstPart The first of the parts, which are numbered one after the other
    function subdivide(uint256 propertyId, string[] calldata metadata) external returns (uint256 firstPart) {
        require(ownerOf(propertyId) == msg.sender, "Not owner");
        require(metadata.length >= 2 && metadata.length <= MAX_PARTS, "Invalid number of parts");
//[rental
        require(userOf(propertyId) == address(0), "Property is rented");
        delete offers[propertyId];
//rental]
        _burn(propertyId);
        delete metadataOf[propertyId];
        firstPart = propertyCount;
        for (uint256 i = 0; i < metadata.length; i++) {
            parentPlusOne[_create(msg.sender, metadata[i])] = propertyId + 1;
        }
        emit PropertySubdivided(propertyId, firstPart, metadata.length);
    }
//subdivision]
//[platforms

    /// @notice State under which name a platform shows a property of the caller
    function setPlatformReference(uint256 propertyId, string calldata platform, string calldata name)
        external
    {
        require(ownerOf(propertyId) == msg.sender, "Not owner");
        platformReference[propertyId][platform] = name;
        emit PlatformReferenceSet(propertyId, platform, name);
    }
//platforms]
//[rental

    /// @notice Offer a property of the caller for rent, or no longer with a price of 0
    function offerRental(uint256 propertyId, uint256 pricePerDay, uint256 maxDays) external {
        require(ownerOf(propertyId) == msg.sender, "Not owner");
        require(pricePerDay <= type(uint128).max, "Invalid price");
        require(maxDays > 0 && maxDays <= 3650, "Invalid period");
        offers[propertyId] = Offer(pricePerDay, maxDays);
        emit RentalOffered(propertyId, pricePerDay, maxDays);
    }

    /// @notice Rent a property for the price that its owner asks
    function rentProperty(uint256 propertyId, uint256 numberOfDays) external payable {
        address owner = ownerOf(propertyId);
        Offer memory offer = offers[propertyId];
        require(offer.pricePerDay > 0, "Not for rent");
        require(userOf(propertyId) == address(0), "Already rented");
        require(numberOfDays > 0 && numberOfDays <= offer.maxDays, "Invalid period");
        require(msg.value == offer.pricePerDay * numberOfDays, "Pay the exact rent");
        credits[owner] += msg.value;
        _setUser(propertyId, msg.sender, uint64(block.timestamp + numberOfDays * 1 days));
        emit PropertyRented(propertyId, msg.sender, rentals[propertyId].endTime, msg.value);
    }

    /// @notice Let somebody use a property without rent
    function setUser(uint256 propertyId, address user, uint64 expires) external {
        require(ownerOf(propertyId) == msg.sender, "Not owner");
        require(userOf(propertyId) == address(0), "Already rented");
        _setUser(propertyId, user, expires);
    }

    /// @notice Who may use a property besides its owner, the zero address for nobody
    function userOf(uint256 propertyId) public view returns (address) {
        Rental memory rental = rentals[propertyId];
        return block.timestamp < rental.endTime ? rental.tenant : address(0);
    }

    function userExpires(uint256 propertyId) external view returns (uint256) {
        return rentals[propertyId].endTime;
    }

    /// @notice Pay out the rents of the caller
    function withdraw() external nonReentrant {
        uint256 amount = credits[msg.sender];
        require(amount > 0, "Nothing to withdraw");
        credits[msg.sender] = 0;
        emit Withdrawn(msg.sender, amount);
        (bool sent, ) = msg.sender.call{value: amount}("");
        require(sent, "Transfer failed");
    }

    function supportsInterface(bytes4 interfaceId) public view override returns (bool) {
        return interfaceId == type(IERC4907).interfaceId || super.supportsInterface(interfaceId);
    }

    function _setUser(uint256 propertyId, address user, uint64 expires) private {
        rentals[propertyId] = Rental(user, expires);
        emit UpdateUser(propertyId, user, expires);
    }

    /// @dev A new owner takes over the tenant, but not the offer
    function _update(address to, uint256 propertyId, address auth) internal override returns (address from) {
        from = super._update(to, propertyId, auth);
        if (from != to) delete offers[propertyId];
    }
//rental]

    function _create(address to, string calldata metadata) private returns (uint256 propertyId) {
        propertyId = propertyCount++;
        metadataOf[propertyId] = metadata;
        _mint(to, propertyId);
        emit PropertyCreated(propertyId, to);
    }
}
