/// @title __NAME__ Cross-Chain Token
/// @notice One supply of tokens on several chains
/// @dev The supply is created on the home chain. A transfer to another chain burns tokens on one
/// and creates as many on the other, against the signatures of the validators, so that the sum
/// over all chains stays the same
contract __NAME__CrossChainToken is ERC20, CrossChainMessages {
    /// @notice The chain on which the supply was created. Give the same one on every chain
    uint256 public immutable homeChainId;

    event TokensBridged(
        address indexed from,
        address indexed to,
        uint256 amount,
        uint256 indexed toChainId
    );
    event TokensReceived(address indexed to, uint256 amount, uint256 indexed fromChainId);

    /// @param initialSupply In the smallest unit, for the deployer. It has to be zero on every
    /// chain but the home chain
    constructor(
        string memory symbol,
        uint256 homeChain,
        uint256 initialSupply,
        address[] memory validators,
        uint256 required
    )
        ERC20("__NAME__", symbol)
        Ownable(msg.sender)
        EIP712("__NAME__CrossChainToken", "1")
        CrossChainMessages(validators, required)
    {
        homeChainId = homeChain;
        if (block.chainid == homeChain) {
            require(initialSupply > 0, "No supply");
            _mint(msg.sender, initialSupply);
        } else {
            require(initialSupply == 0, "The supply is created on the home chain");
        }
    }

    /// @notice Burns tokens here for as many on another chain
    /// @param to Recipient on the other chain
    function bridgeOut(address to, uint256 amount, uint256 toChainId) external {
        require(to != address(0), "Invalid recipient");
        require(amount > 0, "Amount must be positive");
        _burn(msg.sender, amount);
        _send(toChainId, abi.encode(to, amount));
        emit TokensBridged(msg.sender, to, amount, toChainId);
    }

    /// @notice Creates tokens that were burned on another chain. Anyone may bring the signatures
    /// @param number The number of the message there
    function bridgeIn(
        address to,
        uint256 amount,
        uint256 fromChainId,
        uint256 number,
        bytes[] calldata signatures
    ) external {
        _receive(fromChainId, number, abi.encode(to, amount), signatures);
        _mint(to, amount);
        emit TokensReceived(to, amount, fromChainId);
    }
}
