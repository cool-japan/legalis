/// @title __NAME__ Cross-Chain NFT
/// @notice Tokens of which each is on one of several chains at a time
/// @dev Every token is created on the home chain, so that no number is given twice. A transfer to
/// another chain burns the token on one and creates it on the other, with its number and its URI,
/// against the signatures of the validators
contract __NAME__CrossChainNFT is ERC721, CrossChainMessages {
    uint256 public constant MAX_URI_BYTES = 1024;

    /// @notice The chain on which tokens are created. Give the same one on every chain
    uint256 public immutable homeChainId;
    /// @notice The number of the next token, counted on the home chain
    uint256 public nextTokenId;
    mapping(uint256 => string) private _uris;

    event TokenBridged(
        address indexed from,
        address indexed to,
        uint256 indexed tokenId,
        uint256 toChainId
    );
    event TokenReceived(address indexed to, uint256 indexed tokenId, uint256 fromChainId);

    constructor(
        string memory symbol,
        uint256 homeChain,
        address[] memory validators,
        uint256 required
    )
        ERC721("__NAME__", symbol)
        Ownable(msg.sender)
        EIP712("__NAME__CrossChainNFT", "1")
        CrossChainMessages(validators, required)
    {
        homeChainId = homeChain;
    }

    /// @notice Creates a token, on the home chain only
    function mint(address to, string calldata uri) external onlyOwner returns (uint256 tokenId) {
        require(block.chainid == homeChainId, "Tokens are created on the home chain");
        require(bytes(uri).length <= MAX_URI_BYTES, "URI too long");
        tokenId = nextTokenId++;
        _uris[tokenId] = uri;
        _mint(to, tokenId);
    }

    function tokenURI(uint256 tokenId) public view override returns (string memory) {
        _requireOwned(tokenId);
        return _uris[tokenId];
    }

    /// @notice Burns a token here for the same one on another chain
    /// @param to Owner on the other chain
    function bridgeOut(address to, uint256 tokenId, uint256 toChainId) external {
        require(to != address(0), "Invalid recipient");
        string memory uri = tokenURI(tokenId);
        // Fails for a caller who is neither the owner nor approved.
        address from = _update(address(0), tokenId, msg.sender);
        delete _uris[tokenId];
        _send(toChainId, abi.encode(to, tokenId, uri));
        emit TokenBridged(from, to, tokenId, toChainId);
    }

    /// @notice Creates a token that was burned on another chain. Anyone may bring the signatures
    /// @param number The number of the message there
    function bridgeIn(
        address to,
        uint256 tokenId,
        string calldata uri,
        uint256 fromChainId,
        uint256 number,
        bytes[] calldata signatures
    ) external {
        _receive(fromChainId, number, abi.encode(to, tokenId, uri), signatures);
        _uris[tokenId] = uri;
        _mint(to, tokenId);
        emit TokenReceived(to, tokenId, fromChainId);
    }
}
