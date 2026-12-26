/// @title __NAME__ RWA Tokenization
/// @notice One ERC-721 token per real-world asset. An asset counts as verified after a registered
/// verifier has signed what is recorded about it
/// @dev Trusts the registered signers for what they attest; ownership of the asset itself is a
/// matter of law, not of this contract. A verification survives a transfer of the token:
/// verifiedOwner is the holder whom the verifier confirmed.
contract __NAME__RWA is ERC721, AttestedStatements {
    struct Asset {
        string identifier;
        uint256 value;
        bool verified;
        /// Digest of the documents the verifier examined
        bytes32 documentHash;
        address verifiedOwner;
    }

    mapping(uint256 => Asset) public assets;
    uint256 public assetCount;
    /// @notice The verified asset of an identifier (its keccak256) plus one, or zero
    mapping(bytes32 => uint256) public verifiedAsset;

__DECLARATION__
    event AssetTokenized(uint256 indexed assetId, string identifier, uint256 value);
    event AssetVerified(uint256 indexed assetId, address indexed owner, bytes32 documentHash);
    event VerificationRevoked(uint256 indexed assetId);
    event ValueChanged(uint256 indexed assetId, uint256 value);

    constructor(address firstSigner)
        ERC721("__NAME__ RWA", "RWA")
        AttestedStatements("__NAME__RWA", firstSigner)
    {}

    /// @notice Tokenize real-world asset; it is unverified at first
    function tokenizeAsset(string calldata identifier, uint256 value) external returns (uint256) {
        require(bytes(identifier).length > 0, "Identifier required");
        uint256 assetId = assetCount++;
        assets[assetId] = Asset(identifier, value, false, bytes32(0), address(0));
        emit AssetTokenized(assetId, identifier, value);
        _safeMint(msg.sender, assetId);
        return assetId;
    }

    /// @notice Record that a verifier confirmed the asset, its value and its owner
    /// @param documentHash digest of the documents the verifier examined
    /// @param signature EIP-712 signature of a registered signer over the statement
    function verifyAsset(
        uint256 assetId,
        bytes32 documentHash,
        uint256 deadline,
        bytes calldata signature
    ) external {
        Asset storage asset = assets[assetId];
        address owner = ownerOf(assetId);
        require(!asset.verified, "Already verified");
        require(documentHash != bytes32(0), "Documents required");
        bytes32 key = keccak256(bytes(asset.identifier));
        require(verifiedAsset[key] == 0, "Identifier already verified");
__REQUIRE__
        asset.verified = true;
        asset.documentHash = documentHash;
        asset.verifiedOwner = owner;
        verifiedAsset[key] = assetId + 1;
        emit AssetVerified(assetId, owner, documentHash);
    }

    /// @notice Withdraw a verification, as a registered signer
    function revokeVerification(uint256 assetId) external {
        require(isSigner[msg.sender], "Not authorized");
        require(assets[assetId].verified, "Not verified");
        _unverify(assetId);
    }

    /// @notice State a new value, which needs a new verification
    function setValue(uint256 assetId, uint256 value) external {
        require(ownerOf(assetId) == msg.sender, "Not owner");
        assets[assetId].value = value;
        _unverify(assetId);
        emit ValueChanged(assetId, value);
    }

    /// @notice Whether an asset is verified
    function isVerified(uint256 assetId) external view returns (bool) {
        return assets[assetId].verified;
    }

    function _unverify(uint256 assetId) private {
        Asset storage asset = assets[assetId];
        if (!asset.verified) return;
        asset.verified = false;
        delete verifiedAsset[keccak256(bytes(asset.identifier))];
        emit VerificationRevoked(assetId);
    }
}
