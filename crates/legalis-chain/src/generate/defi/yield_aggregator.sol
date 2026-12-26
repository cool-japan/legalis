/// @dev What a yield source has to offer. It works for the caller's own account.
interface IStrategy {
    function asset() external view returns (address);

    /// @notice The yearly yield it expects, with 18 decimals
    function apy() external view returns (uint256);

    /// @notice What the caller could withdraw
    function totalAssets() external view returns (uint256);

    /// @notice Take an amount the caller has approved
    function deposit(uint256 amount) external;

    /// @notice Send an amount to the caller
    function withdraw(uint256 amount) external;
}

/// @title __NAME__ Yield Aggregator
/// @notice An ERC-4626 vault that places deposits with the strategies of the highest yield, each
/// up to its share of the vault
/// @dev Trusts the owner to register sound strategies: apy() and totalAssets() are a strategy's
/// own statements. While one of them fails, deposits and withdrawals fail too, until the owner
/// removes it. The asset must not take a fee on transfers.
contract __NAME__YieldAggregator is ERC4626, Ownable2Step, ReentrancyGuard {
    using SafeERC20 for IERC20;

    struct Strategy {
        IStrategy protocol;
        /// Largest part of the vault's assets it may hold, in basis points
        uint256 allocation;
    }

    uint256 public constant MAX_STRATEGIES = 10;

    Strategy[] public strategies;

    event StrategyAdded(address indexed protocol, uint256 allocation);
    event StrategyRemoved(address indexed protocol, uint256 abandoned);
    event Allocated(address indexed protocol, uint256 amount);
    event Withdrawn(address indexed protocol, uint256 amount);

    constructor(IERC20 token)
        ERC20("__NAME__ Yield Share", "yVAULT")
        ERC4626(token)
        Ownable(msg.sender)
    {}

    /// @notice Everything the vault holds itself or with its strategies
    function totalAssets() public view override returns (uint256 total) {
        total = IERC20(asset()).balanceOf(address(this));
        for (uint256 i = 0; i < strategies.length; i++) {
            total += strategies[i].protocol.totalAssets();
        }
    }

    function strategyCount() external view returns (uint256) {
        return strategies.length;
    }

    /// @notice Register a strategy that may hold up to `allocation` basis points of the assets
    function addStrategy(IStrategy protocol, uint256 allocation) external onlyOwner {
        require(strategies.length < MAX_STRATEGIES, "Too many strategies");
        require(allocation > 0 && allocation <= 10000, "Invalid allocation");
        require(protocol.asset() == asset(), "Other asset");
        for (uint256 i = 0; i < strategies.length; i++) {
            require(strategies[i].protocol != protocol, "Already registered");
        }
        strategies.push(Strategy(protocol, allocation));
        emit StrategyAdded(address(protocol), allocation);
    }

    /// @notice Withdraw everything from a strategy and drop it
    /// @param abandon drop it even if it does not pay; what it holds is lost to the vault
    function removeStrategy(uint256 index, bool abandon) external onlyOwner nonReentrant {
        IStrategy protocol = strategies[index].protocol;
        uint256 lost;
        if (abandon) {
            try protocol.totalAssets() returns (uint256 held) {
                lost = held;
            } catch {
                lost = type(uint256).max;
            }
        } else {
            _withdrawFrom(protocol, protocol.totalAssets());
            require(protocol.totalAssets() == 0, "Assets left");
        }
        strategies[index] = strategies[strategies.length - 1];
        strategies.pop();
        emit StrategyRemoved(address(protocol), lost);
    }

    /// @notice Withdraw from all strategies and place the assets anew
    function rebalance() external onlyOwner nonReentrant {
        for (uint256 i = 0; i < strategies.length; i++) {
            _withdrawFrom(strategies[i].protocol, strategies[i].protocol.totalAssets());
        }
        _allocate();
    }

    /// @dev Virtual shares keep a first depositor from taking the next one's rounding
    function _decimalsOffset() internal pure override returns (uint8) {
        return 6;
    }

    function _deposit(address caller, address receiver, uint256 assets, uint256 shares)
        internal
        override
        nonReentrant
    {
        super._deposit(caller, receiver, assets, shares);
        _allocate();
    }

    function _withdraw(
        address caller,
        address receiver,
        address owner,
        uint256 assets,
        uint256 shares
    ) internal override nonReentrant {
        _free(assets);
        super._withdraw(caller, receiver, owner, assets, shares);
    }

    /// @dev Places idle assets with the best strategy that has room, then with the next one.
    /// What no strategy may take stays in the vault.
    function _allocate() private {
        IERC20 token = IERC20(asset());
        uint256 total = totalAssets();
        uint256 idle = token.balanceOf(address(this));
        bool[] memory seen = new bool[](strategies.length);
        while (idle > 0) {
            (bool found, uint256 index) = _next(seen, true);
            if (!found) break;
            seen[index] = true;
            IStrategy protocol = strategies[index].protocol;
            uint256 limit = Math.mulDiv(total, strategies[index].allocation, 10000);
            uint256 held = protocol.totalAssets();
            if (held >= limit) continue;
            uint256 amount = Math.min(limit - held, idle);
            token.forceApprove(address(protocol), amount);
            protocol.deposit(amount);
            require(token.balanceOf(address(this)) == idle - amount, "Deposit not taken");
            idle -= amount;
            emit Allocated(address(protocol), amount);
        }
    }

    /// @dev Makes `amount` available, from the strategies of the lowest yield first
    function _free(uint256 amount) private {
        uint256 idle = IERC20(asset()).balanceOf(address(this));
        bool[] memory seen = new bool[](strategies.length);
        while (idle < amount) {
            (bool found, uint256 index) = _next(seen, false);
            require(found, "Not enough assets");
            seen[index] = true;
            IStrategy protocol = strategies[index].protocol;
            uint256 part = Math.min(amount - idle, protocol.totalAssets());
            _withdrawFrom(protocol, part);
            idle += part;
        }
    }

    /// @dev The unseen strategy with the highest or lowest yield
    function _next(bool[] memory seen, bool highest)
        private
        view
        returns (bool found, uint256 index)
    {
        uint256 best;
        for (uint256 i = 0; i < strategies.length; i++) {
            if (seen[i]) continue;
            uint256 yield_ = strategies[i].protocol.apy();
            if (!found || (highest ? yield_ > best : yield_ < best)) {
                (found, index, best) = (true, i, yield_);
            }
        }
    }

    function _withdrawFrom(IStrategy protocol, uint256 amount) private {
        if (amount == 0) return;
        IERC20 token = IERC20(asset());
        uint256 balance = token.balanceOf(address(this));
        protocol.withdraw(amount);
        require(token.balanceOf(address(this)) - balance == amount, "Strategy did not pay");
        emit Withdrawn(address(protocol), amount);
    }
}
