/// @title __NAME__ Algorithmic Stablecoin
/// @notice An ERC-20 token whose supply follows its price: every balance grows or shrinks in
/// proportion when the price leaves the band around the target
/// @dev Trusts the price feed of this token and, for the time of a rebase, the keeper. A changing
/// supply does not guarantee the peg. Pools that keep their own records of balances have to be
/// told about a rebase.
contract __NAME__Stablecoin is Ownable2Step, PriceFeedReader {
    string public constant name = "__NAME__ Stablecoin";
    string public constant symbol = "ASC";
    uint8 public constant decimals = 18;

    /// @notice The price the supply is steered to: 1.00
    uint256 public constant targetPrice = 1e18;
    /// @notice No rebase while the price is within 5% of the target
    uint256 public constant DEVIATION_THRESHOLD = 5e16;
    /// @notice A rebase corrects a tenth of the deviation
    uint256 public constant REBASE_LAG = 10;
    /// @notice A rebase changes the supply by at most 10%
    uint256 public constant MAX_CHANGE = 1e17;
    uint256 public constant REBASE_INTERVAL = 1 days;
    uint256 public constant MAX_SUPPLY = type(uint128).max;
    uint256 public constant MIN_SUPPLY = 1e18;

    uint256 public totalSupply;
    address public keeper;
    uint256 public lastRebase;
    /// @notice Balances are kept in units whose value in tokens a rebase changes
    uint256 public unitsPerToken;
    mapping(address => uint256) public units;
    mapping(address => mapping(address => uint256)) public allowance;

    event Transfer(address indexed from, address indexed to, uint256 value);
    event Approval(address indexed holder, address indexed spender, uint256 value);
    event KeeperSet(address indexed keeper);
    event Rebased(uint256 price, uint256 oldSupply, uint256 newSupply);

    modifier onlyKeeper() {
        require(msg.sender == keeper, "Not the keeper");
        _;
    }

    constructor(address feed, uint256 maxAge, address firstKeeper, uint256 initialSupply)
        Ownable(msg.sender)
        PriceFeedReader(feed, maxAge)
    {
        require(firstKeeper != address(0), "Keeper required");
        require(initialSupply >= MIN_SUPPLY && initialSupply <= MAX_SUPPLY, "Invalid supply");
        keeper = firstKeeper;
        totalSupply = initialSupply;
        unitsPerToken = type(uint256).max / initialSupply;
        units[msg.sender] = initialSupply * unitsPerToken;
        lastRebase = block.timestamp;
        emit KeeperSet(firstKeeper);
        emit Transfer(address(0), msg.sender, initialSupply);
    }

    function setKeeper(address newKeeper) external onlyOwner {
        require(newKeeper != address(0), "Keeper required");
        keeper = newKeeper;
        emit KeeperSet(newKeeper);
    }

    function balanceOf(address account) public view returns (uint256) {
        return units[account] / unitsPerToken;
    }

    function transfer(address to, uint256 value) external returns (bool) {
        _transfer(msg.sender, to, value);
        return true;
    }

    function approve(address spender, uint256 value) external returns (bool) {
        allowance[msg.sender][spender] = value;
        emit Approval(msg.sender, spender, value);
        return true;
    }

    function transferFrom(address from, address to, uint256 value) external returns (bool) {
        uint256 allowed = allowance[from][msg.sender];
        require(allowed >= value, "Insufficient allowance");
        if (allowed != type(uint256).max) {
            allowance[from][msg.sender] = allowed - value;
        }
        _transfer(from, to, value);
        return true;
    }

    /// @notice The supply that a rebase at this price would set
    function supplyAt(uint256 price) public view returns (uint256) {
        uint256 deviation = price > targetPrice ? price - targetPrice : targetPrice - price;
        if (deviation <= DEVIATION_THRESHOLD) return totalSupply;
        uint256 change = Math.min(deviation / REBASE_LAG, MAX_CHANGE);
        uint256 amount = Math.mulDiv(totalSupply, change, 1e18);
        return price > targetPrice
            ? Math.min(totalSupply + amount, MAX_SUPPLY)
            : Math.max(totalSupply - amount, MIN_SUPPLY);
    }

    /// @notice Adjust the supply to the price of the feed, at most once a day
    function rebase() external onlyKeeper returns (uint256 newSupply) {
        require(block.timestamp >= lastRebase + REBASE_INTERVAL, "Too soon");
        uint256 price = latestPrice();
        newSupply = supplyAt(price);
        emit Rebased(price, totalSupply, newSupply);
        lastRebase = block.timestamp;
        if (newSupply != totalSupply) {
            totalSupply = newSupply;
            unitsPerToken = type(uint256).max / newSupply;
        }
    }

    function _transfer(address from, address to, uint256 value) private {
        require(to != address(0), "Invalid recipient");
        require(balanceOf(from) >= value, "Insufficient balance");
        uint256 moved = value * unitsPerToken;
        units[from] -= moved;
        units[to] += moved;
        emit Transfer(from, to, value);
    }
}
