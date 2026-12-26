/// @title __NAME__ Unified Liquidity Pool
/// @notice Pools of one token each, spread over several chains: what was added on one chain can be
/// taken on another one
/// @dev Everyone has a claim, on one chain, for what they added. A claim moves to another chain
/// against the signatures of the validators; the tokens stay where they are. All claims together
/// are as much as all tokens together, but not on each chain: a claim is paid from the tokens on
/// its chain, and waits, or moves, when there are not enough. The pools earn nothing
contract __NAME__UnifiedLiquidity is CrossChainMessages, ExactTransfers {
    bytes32 private constant CLAIM = keccak256("claim");
    bytes32 private constant REPORT = keccak256("report");

    struct Report {
        uint256 liquidity;
        uint256 number;
        uint256 receivedAt;
    }

    /// @notice The token of a pool on this chain
    mapping(bytes32 => IERC20) public poolToken;
    /// @notice The tokens of a pool on this chain
    mapping(bytes32 => uint256) public localLiquidity;
    /// @notice What someone can take from a pool on this chain
    mapping(bytes32 => mapping(address => uint256)) public claims;
    /// @notice The last report about a pool from another chain
    mapping(bytes32 => mapping(uint256 => Report)) public reports;

    event PoolCreated(bytes32 indexed poolId, string name, address token, uint8 decimals);
    event LiquidityAdded(bytes32 indexed poolId, address indexed provider, uint256 amount);
    event LiquidityRemoved(bytes32 indexed poolId, address indexed provider, uint256 amount);
    event ClaimSent(
        bytes32 indexed poolId,
        address indexed from,
        address indexed to,
        uint256 amount,
        uint256 toChainId
    );
    event ClaimReceived(
        bytes32 indexed poolId,
        address indexed to,
        uint256 amount,
        uint256 fromChainId
    );
    event LiquidityReported(bytes32 indexed poolId, uint256 indexed chainId, uint256 liquidity);

    constructor(address[] memory validators, uint256 required)
        Ownable(msg.sender)
        EIP712("__NAME__UnifiedLiquidity", "1")
        CrossChainMessages(validators, required)
    {}

    /// @notice The id of a pool, the same on every chain. Tokens with other decimals have another
    /// pool, because their amounts mean something else
    function poolIdOf(string memory name, uint8 decimals) public pure returns (bytes32) {
        return keccak256(abi.encode(name, decimals));
    }

    /// @notice Creates a pool on this chain. Give it the same name on every chain
    /// @param token What stands on this chain for the token of the pool
    function createPool(string calldata name, IERC20Metadata token)
        external
        onlyOwner
        returns (bytes32 poolId)
    {
        uint8 decimals = token.decimals();
        poolId = poolIdOf(name, decimals);
        require(address(poolToken[poolId]) == address(0), "Pool exists");
        poolToken[poolId] = token;
        emit PoolCreated(poolId, name, address(token), decimals);
    }

    /// @notice Adds tokens to a pool on this chain
    function addLiquidity(bytes32 poolId, uint256 amount) external whenNotPaused nonReentrant {
        IERC20 token = _tokenOf(poolId);
        require(amount > 0, "Amount must be positive");
        _pull(token, amount);
        localLiquidity[poolId] += amount;
        claims[poolId][msg.sender] += amount;
        emit LiquidityAdded(poolId, msg.sender, amount);
    }

    /// @notice Takes tokens from a pool on this chain, wherever they were added
    function removeLiquidity(bytes32 poolId, uint256 amount) external whenNotPaused nonReentrant {
        IERC20 token = _tokenOf(poolId);
        require(amount > 0, "Amount must be positive");
        require(claims[poolId][msg.sender] >= amount, "Insufficient claim");
        require(localLiquidity[poolId] >= amount, "Not enough liquidity on this chain");
        claims[poolId][msg.sender] -= amount;
        localLiquidity[poolId] -= amount;
        SafeERC20.safeTransfer(token, msg.sender, amount);
        emit LiquidityRemoved(poolId, msg.sender, amount);
    }

    /// @notice Moves a claim to another chain
    /// @param to Who has the claim there
    function moveClaim(bytes32 poolId, address to, uint256 amount, uint256 toChainId) external {
        require(to != address(0), "Invalid recipient");
        require(amount > 0, "Amount must be positive");
        require(claims[poolId][msg.sender] >= amount, "Insufficient claim");
        claims[poolId][msg.sender] -= amount;
        _send(toChainId, abi.encode(CLAIM, poolId, to, amount));
        emit ClaimSent(poolId, msg.sender, to, amount, toChainId);
    }

    /// @notice Takes in a claim from another chain. Anyone may bring the signatures
    /// @param number The number of the message there
    function receiveClaim(
        bytes32 poolId,
        address to,
        uint256 amount,
        uint256 fromChainId,
        uint256 number,
        bytes[] calldata signatures
    ) external {
        _receive(fromChainId, number, abi.encode(CLAIM, poolId, to, amount), signatures);
        claims[poolId][to] += amount;
        emit ClaimReceived(poolId, to, amount, fromChainId);
    }

    /// @notice Tells another chain what a pool has on this one
    function reportLiquidity(bytes32 poolId, uint256 toChainId) external {
        _tokenOf(poolId);
        _send(toChainId, abi.encode(REPORT, poolId, localLiquidity[poolId]));
    }

    /// @notice Takes in what a pool has on another chain. Anyone may bring the signatures
    function receiveReport(
        bytes32 poolId,
        uint256 liquidity,
        uint256 fromChainId,
        uint256 number,
        bytes[] calldata signatures
    ) external {
        require(number > reports[poolId][fromChainId].number, "Older than the last report");
        _receive(fromChainId, number, abi.encode(REPORT, poolId, liquidity), signatures);
        reports[poolId][fromChainId] = Report(liquidity, number, block.timestamp);
        emit LiquidityReported(poolId, fromChainId, liquidity);
    }

    /// @notice What a pool has on this chain, and on the others by their last reports. A chain that
    /// never reported counts as nothing
    /// @return total The sum
    /// @return oldestReport When the oldest of these reports came in, 0 when one is missing
    function getTotalLiquidity(bytes32 poolId)
        external
        view
        returns (uint256 total, uint256 oldestReport)
    {
        total = localLiquidity[poolId];
        oldestReport = block.timestamp;
        uint256[] memory chains = peerChains();
        for (uint256 i = 0; i < chains.length; i++) {
            Report storage last = reports[poolId][chains[i]];
            total += last.liquidity;
            if (last.receivedAt < oldestReport) {
                oldestReport = last.receivedAt;
            }
        }
    }

    function _tokenOf(bytes32 poolId) private view returns (IERC20 token) {
        token = poolToken[poolId];
        require(address(token) != address(0), "Unknown pool");
    }
}
