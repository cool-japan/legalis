import "@openzeppelin/contracts/access/Ownable2Step.sol";
import "@openzeppelin/contracts/token/ERC721/ERC721.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @dev The messenger that carries the messages: the one of
/// `ContractGenerator::generate_cross_chain_message_passing`, or one with the same interface
interface ICrossChainMessenger {
    function sendMessage(uint256 destChain, address receiver, bytes calldata payload)
        external
        returns (uint256 messageId);
}

//[convert
/// @dev Turns the address of a description into one for this platform
interface IFormatConverter {
    function convert(uint8 fromPlatform, string calldata metadata) external view returns (string memory);
}

//convert]
/// @title __NAME__
/// @notice Brings tokens of ERC-721 from one metaverse platform to another and back
/// @dev One of these contracts stands on the chain of each platform. The original of a token is
/// locked here while a representation, a token of this contract, exists on the other platform; it
/// is released when the representation was burned there. A platform here is such a contract, not a
/// service of the company with this name: a world shows the representations if it wants to.
/// Trusts: the messenger with its relayers, and the owner, who names the other contracts. With
/// both, originals can be released without a representation being burned.
contract __NAME__ is ERC721, Ownable2Step, ReentrancyGuard {
    enum Platform { Decentraland, TheSandbox, SomniumSpace, Cryptovoxels, Custom }

    /// @notice The contract of another platform
    struct Counterpart {
        uint256 chainId;
        address portal;
    }

    /// @notice Where the original of a representation is
    struct Origin {
        uint8 platform;
        address collection;
        uint256 tokenId;
    }

    /// @notice The platform of this contract
    uint8 public immutable homePlatform;
    ICrossChainMessenger public immutable messenger;
    mapping(uint8 platform => Counterpart) public counterparts;
    mapping(uint8 platform => bool) public supportedPlatforms;
    /// @notice The platform that an original is locked for, plus 1; 0 when it is not locked
    mapping(address collection => mapping(uint256 tokenId => uint256)) public lockedFor;
    mapping(uint256 assetId => Origin) public originOf;
//[metadata
    mapping(uint256 assetId => string) private metadataOf;
//metadata]
//[convert
    /// @notice The converter of descriptions from another platform, zero for none
    mapping(uint8 platform => IFormatConverter) public converters;

    event ConverterSet(uint8 indexed platform, address converter);
//convert]

    event CounterpartSet(uint8 indexed platform, uint256 chainId, address portal);
    event AssetLocked(address indexed collection, uint256 indexed tokenId, address indexed owner);
    event AssetBridged(address indexed collection, uint256 indexed tokenId, uint8 indexed toPlatform, address recipient);
    event AssetReceived(uint256 indexed assetId, uint8 indexed fromPlatform, address indexed recipient);
    event AssetUnlocked(address indexed collection, uint256 indexed tokenId, address indexed recipient);

    constructor(uint8 platform, ICrossChainMessenger carrier) ERC721("__NAME__", "PORTAL") Ownable(msg.sender) {
__PLATFORMS__        require(platform <= uint8(type(Platform).max) && supportedPlatforms[platform], "Platform not supported");
        require(address(carrier).code.length > 0, "Messenger required");
        homePlatform = platform;
        messenger = carrier;
    }

    /// @notice Name the contract of another platform. Once, since originals are locked for it.
    function setCounterpart(uint8 platform, uint256 chainId, address portal) external onlyOwner {
        require(supportedPlatforms[platform] && platform != homePlatform, "Platform not supported");
        require(portal != address(0), "Invalid counterpart");
        require(counterparts[platform].portal == address(0), "Already set");
        for (uint8 i = 0; i <= uint8(type(Platform).max); i++) {
            require(
                counterparts[i].portal != portal || counterparts[i].chainId != chainId, "Used for another platform"
            );
        }
        counterparts[platform] = Counterpart(chainId, portal);
        emit CounterpartSet(platform, chainId, portal);
    }
//[convert

    function setConverter(uint8 platform, IFormatConverter converter) external onlyOwner {
        converters[platform] = converter;
        emit ConverterSet(platform, address(converter));
    }
//convert]

    /// @notice Bring a token of the caller, who has approved this contract for it, to a platform
    /// @param collection The contract of the token; this one to bring a representation back
    /// @param recipient Who gets the token there
    function bridgeAsset(IERC721 collection, uint256 tokenId, uint8 toPlatform, address recipient)
        external
        nonReentrant
        returns (uint256 messageId)
    {
        require(recipient != address(0), "Invalid recipient");
        require(collection.ownerOf(tokenId) == msg.sender, "Not owner");
        Counterpart memory there = counterparts[toPlatform];
        require(there.portal != address(0), "No contract for the platform");
        bytes memory payload;
        if (address(collection) == address(this)) {
            Origin memory origin = originOf[tokenId];
            require(origin.platform == toPlatform, "Back to the original first");
            delete originOf[tokenId];
//[metadata
            delete metadataOf[tokenId];
//metadata]
            _burn(tokenId);
            payload = abi.encode(true, origin.collection, origin.tokenId, recipient, "");
        } else {
            require(lockedFor[address(collection)][tokenId] == 0, "Asset is locked");
            lockedFor[address(collection)][tokenId] = uint256(toPlatform) + 1;
//[metadata
            string memory metadata = _describe(address(collection), tokenId);
//metadata]
//[!metadata
            string memory metadata = "";
//!metadata]
            collection.transferFrom(msg.sender, address(this), tokenId);
            require(collection.ownerOf(tokenId) == address(this), "Token not received");
            emit AssetLocked(address(collection), tokenId, msg.sender);
            payload = abi.encode(false, address(collection), tokenId, recipient, metadata);
        }
        emit AssetBridged(address(collection), tokenId, toPlatform, recipient);
        messageId = messenger.sendMessage(there.chainId, there.portal, payload);
    }

    /// @notice Called by the messenger with a message of another chain
    function onCrossChainMessage(uint256 sourceChain, address sender, bytes calldata payload)
        external
        nonReentrant
    {
        require(msg.sender == address(messenger), "Not the messenger");
        uint8 platform = _platformOf(sourceChain, sender);
//[metadata
        (bool back, address collection, uint256 tokenId, address recipient, string memory metadata) =
            abi.decode(payload, (bool, address, uint256, address, string));
//metadata]
//[!metadata
        (bool back, address collection, uint256 tokenId, address recipient, ) =
            abi.decode(payload, (bool, address, uint256, address, string));
//!metadata]
        if (back) {
            require(lockedFor[collection][tokenId] == uint256(platform) + 1, "Not locked for the platform");
            lockedFor[collection][tokenId] = 0;
            emit AssetUnlocked(collection, tokenId, recipient);
            IERC721(collection).transferFrom(address(this), recipient, tokenId);
        } else {
            uint256 assetId = assetIdOf(platform, collection, tokenId);
            originOf[assetId] = Origin(platform, collection, tokenId);
//[convert
            if (address(converters[platform]) != address(0)) {
                metadata = converters[platform].convert(platform, metadata);
            }
//convert]
//[metadata
            metadataOf[assetId] = metadata;
//metadata]
            _mint(recipient, assetId);
            emit AssetReceived(assetId, platform, recipient);
        }
    }

    /// @notice The number of the token that represents an original of another platform here
    function assetIdOf(uint8 platform, address collection, uint256 tokenId) public pure returns (uint256) {
        return uint256(keccak256(abi.encode(platform, collection, tokenId)));
    }
//[metadata

    /// @notice The address of the description, as the original had it
//[convert
    /// or as the converter made it
//convert]
    function tokenURI(uint256 assetId) public view override returns (string memory) {
        _requireOwned(assetId);
        return metadataOf[assetId];
    }

    /// @dev Tokens need not have a description
    function _describe(address collection, uint256 tokenId) private view returns (string memory) {
        try IERC721Metadata(collection).tokenURI(tokenId) returns (string memory metadata) {
            return metadata;
        } catch {
            return "";
        }
    }
//metadata]

    function _platformOf(uint256 chainId, address portal) private view returns (uint8) {
        for (uint8 i = 0; i <= uint8(type(Platform).max); i++) {
            if (portal != address(0) && counterparts[i].portal == portal && counterparts[i].chainId == chainId) {
                return i;
            }
        }
        revert("Unknown sender");
    }
}
