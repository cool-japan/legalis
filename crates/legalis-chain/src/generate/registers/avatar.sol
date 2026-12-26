//[attested
__ATTESTED__
//attested]
/// @title __NAME__
/// @notice Avatars and the rights in them, one avatar per account
contract __NAME__ __BASE__{
    struct Avatar {
        address owner;
        uint256 createdAt;
//[identity
        /// @dev Salted hash of the data that identify the avatar
        bytes32 identityHash;
//identity]
    }

    address public immutable admin;
    mapping(uint256 => Avatar) public avatars;
    mapping(address => uint256) public ownerToAvatar;
    uint256 public avatarCount;
//[identity
    mapping(bytes32 identityHash => uint256) public avatarOfIdentity;
//identity]
//[commercial
    /// @notice Until when somebody may use an avatar commercially
    mapping(uint256 avatarId => mapping(address licensee => uint256)) public licensedUntil;
//commercial]
//[privacy
    /// @notice Whether an account may get the private data of an avatar from whoever holds them
    mapping(uint256 avatarId => mapping(address viewer => bool)) private viewers;
//privacy]
//[portability
    mapping(uint256 avatarId => address) public offeredTo;
//portability]
//[platforms
    /// @notice Hash of the account of an avatar on another platform, as a signer has confirmed it
    mapping(uint256 avatarId => mapping(bytes32 platform => bytes32)) public platformAccounts;
//platforms]
//[biometric
    /// @notice Hash of the biometric template that a signer has compared with the owner
    mapping(uint256 avatarId => bytes32) public biometricTemplates;
//biometric]
//[reputation

    struct ReputationEntry {
        address rater;
        int256 change;
        uint256 score;
        uint256 timestamp;
        bytes32 reason;
    }

    uint256 public constant MAX_REPUTATION = 1000;
    /// @notice Most points by which one rating changes the score
    uint256 public constant MAX_REPUTATION_CHANGE = 10;
    /// @notice Seconds between two ratings of an avatar by the same rater
    uint256 public constant RATING_INTERVAL = 1 days;
    mapping(address => bool) public isRater;
    mapping(uint256 avatarId => uint256) public reputationScores;
    mapping(uint256 avatarId => ReputationEntry[]) private reputationHistory;
    mapping(uint256 avatarId => mapping(address rater => uint256)) public lastRated;

    event RaterSet(address indexed rater, bool allowed);
    event ReputationUpdated(
        uint256 indexed avatarId, address indexed rater, int256 change, uint256 newScore, bytes32 reason
    );
//reputation]

    event AvatarCreated(uint256 indexed avatarId, address indexed owner);
//[identity
    event IdentityChanged(uint256 indexed avatarId, bytes32 identityHash);
//identity]
//[commercial
    event LicenceSet(uint256 indexed avatarId, address indexed licensee, uint256 until);
//commercial]
//[privacy
    event ViewerSet(uint256 indexed avatarId, address indexed viewer, bool allowed);
//privacy]
//[portability
    event AvatarTransferred(uint256 indexed avatarId, address indexed from, address indexed to);
//portability]
//[platforms
    event PlatformLinked(uint256 indexed avatarId, bytes32 indexed platform, bytes32 account);
//platforms]
//[biometric
    event BiometricBound(uint256 indexed avatarId, bytes32 template);
//biometric]

__DECLARATIONS__
    modifier onlyAvatarOwner(uint256 avatarId) {
        require(avatars[avatarId].owner == msg.sender, "Not owner");
        _;
    }

    constructor(__PARAMETER__) __INITIALIZER__{
        admin = msg.sender;
    }

//[identity
    /// @notice Create the avatar of the caller
    /// @param identityHash Salted hash of the data that identify it; no other avatar can have it
    function createAvatar(bytes32 identityHash) external returns (uint256 avatarId) {
        require(ownerToAvatar[msg.sender] == 0, "Avatar already exists");
        avatarId = ++avatarCount;
        avatars[avatarId] = Avatar(msg.sender, block.timestamp, bytes32(0));
        _setIdentity(avatarId, identityHash);
//identity]
//[!identity
    /// @notice Create the avatar of the caller
    function createAvatar() external returns (uint256 avatarId) {
        require(ownerToAvatar[msg.sender] == 0, "Avatar already exists");
        avatarId = ++avatarCount;
        avatars[avatarId] = Avatar(msg.sender, block.timestamp);
//!identity]
        ownerToAvatar[msg.sender] = avatarId;
        emit AvatarCreated(avatarId, msg.sender);
    }
//[identity

    /// @notice Change the identity of an avatar of the caller
    function setIdentity(uint256 avatarId, bytes32 identityHash) external onlyAvatarOwner(avatarId) {
        _setIdentity(avatarId, identityHash);
    }

    function _setIdentity(uint256 avatarId, bytes32 identityHash) private {
        require(identityHash != bytes32(0), "Identity required");
        require(avatarOfIdentity[identityHash] == 0, "Identity already in use");
        avatarOfIdentity[avatars[avatarId].identityHash] = 0;
        avatarOfIdentity[identityHash] = avatarId;
        avatars[avatarId].identityHash = identityHash;
        emit IdentityChanged(avatarId, identityHash);
    }
//identity]
//[commercial

    /// @notice Let somebody use an avatar of the caller commercially, or no longer with 0
    function grantCommercialRights(uint256 avatarId, address licensee, uint256 until)
        external
        onlyAvatarOwner(avatarId)
    {
        require(licensee != address(0), "Invalid licensee");
        licensedUntil[avatarId][licensee] = until;
        emit LicenceSet(avatarId, licensee, until);
    }

    function mayUseCommercially(uint256 avatarId, address user) external view returns (bool) {
        require(avatars[avatarId].owner != address(0), "Avatar does not exist");
        return user == avatars[avatarId].owner || block.timestamp < licensedUntil[avatarId][user];
    }
//commercial]
//[privacy

    /// @notice Let somebody see the private data of an avatar of the caller, or no longer
    /// @dev They stay off the chain; whoever holds them asks `mayView`
    function setViewer(uint256 avatarId, address viewer, bool allowed) external onlyAvatarOwner(avatarId) {
        viewers[avatarId][viewer] = allowed;
        emit ViewerSet(avatarId, viewer, allowed);
    }

    function mayView(uint256 avatarId, address viewer) external view returns (bool) {
        require(avatars[avatarId].owner != address(0), "Avatar does not exist");
        return viewer == avatars[avatarId].owner || viewers[avatarId][viewer];
    }
//privacy]
//[portability

    /// @notice Offer an avatar of the caller to an account without one, which has to accept it
    function offerAvatar(uint256 avatarId, address to) external onlyAvatarOwner(avatarId) {
        offeredTo[avatarId] = to;
    }

    /// @notice Take over an avatar with its history
    function acceptAvatar(uint256 avatarId) external {
        require(avatarId != 0 && offeredTo[avatarId] == msg.sender, "Not offered");
        require(ownerToAvatar[msg.sender] == 0, "Avatar already exists");
        address from = avatars[avatarId].owner;
        delete offeredTo[avatarId];
        delete ownerToAvatar[from];
//[biometric
        // It was that of the owner before
        delete biometricTemplates[avatarId];
//biometric]
        avatars[avatarId].owner = msg.sender;
        ownerToAvatar[msg.sender] = avatarId;
        emit AvatarTransferred(avatarId, from, msg.sender);
    }
//portability]
//[platforms

    /// @notice Link the account of an avatar on another platform, with the statement of a signer
    /// @param platform Hash of the name of the platform
    /// @param account Hash of the name of the account there
    function linkPlatform(
        uint256 avatarId,
        bytes32 platform,
        bytes32 account,
        uint256 deadline,
        bytes calldata signature
    ) external onlyAvatarOwner(avatarId) {
__REQUIRE_PLATFORM__
        platformAccounts[avatarId][platform] = account;
        emit PlatformLinked(avatarId, platform, account);
    }
//platforms]
//[biometric

    /// @notice Bind an avatar to the owner's biometric template, with the statement of a signer
    /// @param template Salted hash of the template, which stays off the chain
    function bindBiometric(uint256 avatarId, bytes32 template, uint256 deadline, bytes calldata signature)
        external
        onlyAvatarOwner(avatarId)
    {
        require(template != bytes32(0), "Template required");
__REQUIRE_BIOMETRIC__
        biometricTemplates[avatarId] = template;
        emit BiometricBound(avatarId, template);
    }
//biometric]
//[reputation

    /// @notice Let an account rate avatars, or stop it
    function setRater(address rater, bool allowed) external {
        require(msg.sender == admin, "Not authorized");
        isRater[rater] = allowed;
        emit RaterSet(rater, allowed);
    }

    /// @notice Change the score of an avatar by a few points
    /// @param reason Hash of the text or document that explains it
    function updateReputation(uint256 avatarId, int256 change, bytes32 reason) external {
        require(isRater[msg.sender], "Not a rater");
        require(avatars[avatarId].owner != address(0), "Avatar does not exist");
        require(avatars[avatarId].owner != msg.sender, "Own avatar");
        require(
            change != 0 && change >= -int256(MAX_REPUTATION_CHANGE) && change <= int256(MAX_REPUTATION_CHANGE),
            "Change too large"
        );
        uint256 last = lastRated[avatarId][msg.sender];
        require(last == 0 || block.timestamp >= last + RATING_INTERVAL, "Rated too recently");
        lastRated[avatarId][msg.sender] = block.timestamp;
        int256 sum = int256(reputationScores[avatarId]) + change;
        uint256 score = sum < 0 ? 0 : sum > int256(MAX_REPUTATION) ? MAX_REPUTATION : uint256(sum);
        reputationScores[avatarId] = score;
        reputationHistory[avatarId].push(ReputationEntry(msg.sender, change, score, block.timestamp, reason));
        emit ReputationUpdated(avatarId, msg.sender, change, score, reason);
    }

    function getReputationCount(uint256 avatarId) external view returns (uint256) {
        return reputationHistory[avatarId].length;
    }

    function getReputationEntry(uint256 avatarId, uint256 index) external view returns (ReputationEntry memory) {
        return reputationHistory[avatarId][index];
    }
//reputation]
}
